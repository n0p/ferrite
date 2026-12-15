/*
 * Our AMBE+2 (DMR, 3600x2450) vocoder in C: the encoder and decoder of py/ambe_encoder.py, py/ambe_analysis.py and
 * py/ambe_decoder.py (which stay the reference: c/test compares the two).
 *
 * Frames are 9 bytes, the 72 channel bits MSB first (as a DMR voice burst carries three of them).
 * For the radio's CK803S (no FPU, 32 x 32 -> 64 bit products in a library call): the per-sample loops are integer,
 * the few hundred operations a frame on the parameters are float. c/ref is the double version this one is checked
 * against (py/c_eval.py).
 */
#ifndef AMBE_H
#define AMBE_H

#include <stdint.h>

typedef float ambe_real;

#define AMBE_N 160   /* samples a frame, 20 ms at 8 kHz */

/* Frame layer keeps its work in the caller's ambe_work: no mutable file-scope
   state, so one encoder and its scratch are reentrant across calls/threads. */
#ifndef AMBE_FSH
#define AMBE_FSH 1
#endif
#define AMBE_NFFT (1024 >> AMBE_FSH)
#define AMBE_NBINS (AMBE_NFFT / 2 + 1)
#define AMBE_SCRATCH_WORDS 2052
#define AMBE_FIT_POINTS 58

typedef struct {
    uint32_t en[AMBE_FIT_POINTS], proj[AMBE_FIT_POINTS], ww[AMBE_FIT_POINTS];
} ambe_fit;

/* One frame's work scratch; 10,968 bytes on every target (no pointers). */
typedef struct {
    int32_t scratch[AMBE_SCRATCH_WORDS];  /* 8,208 B: FFT, E(P), tracker, quantizer */
    uint32_t spec_e[AMBE_NBINS + 1];      /* 1,032 B: cumulative spectrum energy per bin */
    ambe_fit fit;                         /* 696 B: harmonic fit of the moment */
    int16_t sr[AMBE_NBINS];               /* 514 B: spectrum real part */
    int16_t si[AMBE_NBINS];               /* 514 B: spectrum imaginary part */
    int dstar_rate;                       /* 4 B: D-STAR rate flag */
} ambe_work;

/* ---- frame layer (ambe_frame.c) ---- */

/* 49 vocoder bits (one a byte, 0 / 1) -> 9 bytes */
void ambe_encode_frame(const uint8_t d49[49], uint8_t out9[9]);
/* 9 bytes -> 49 vocoder bits; returns the bit errors corrected in C0 + C1 */
int ambe_decode_frame(const uint8_t in9[9], uint8_t d49[49]);
/* b0..b8 <-> 49 bits */
void ambe_unpack_b(const uint8_t d49[49], int b[9]);
void ambe_pack_b(const int b[9], uint8_t d49[49]);

/* ---- parameters (shared by the decoder and the encoder's decoder mirror) ---- */

typedef struct {
    ambe_real w0;
    uint32_t w0q;                /* w0 as a phase step, 2^32 = 2 pi */
    int L;
    int32_t gamma;               /* Q12 */
    int repeat;
    int Vl[58];
    int32_t Ml[58];              /* spectral amplitudes, Q6 */
    int32_t log2Ml[58];          /* Q12 */
    uint32_t PHIl[58];           /* phases, 2^32 = 2 pi */
    uint32_t PSIl[58];
} ambe_parms;

void ambe_parms_init(ambe_parms *p);
/* 0 voice / silence, 2 erasure, 3 tone; updates prev as mbelib (py decode_parms, unvc_scale False) */
int ambe_decode_parms(const uint8_t d49[49], ambe_parms *cur, ambe_parms *prev);

/* D-STAR's AMBE 3600x2400: a voice frame's 9 bytes as on air (each byte LSB first) -> its 49 bits (returned: the bit
   errors corrected in C0 and C1, plus 1 if C1's 24th bit, its parity, is wrong: MMDVMHost's count of the 48), and the
   parameters (0, or 3: a tone frame) */
int ambe_dstar_decode_frame(const uint8_t in9[9], uint8_t d49[49]);
int ambe_dstar_decode_parms(const uint8_t d49[49], ambe_parms *cur, ambe_parms *prev);
/* ... and back: the 49 bits -> 9 bytes as sent; b[0..8] (b0 7 bits, b1 4, b2 6, b3 9, b4 7, b5 - b7 4, b8 3) -> the
   49 bits */
void ambe_dstar_encode_frame(const uint8_t d49[49], uint8_t out9[9]);
void ambe_dstar_pack_b(const int b[9], uint8_t d49[49]);

/* ---- decoder (ambe_dec.c) ---- */

typedef struct {
    ambe_parms cur, prev, prev_enh, keep;
    int32_t noise_tail[AMBE_N];  /* Q4 */
    int32_t hp[2][4];            /* the two high-pass sections' x1 x2 y1 y2, Q8 */
    int ntones;                  /* tone synthesis: frequencies playing, their phase step, phase and level */
    uint32_t tone_w[4], tone_phase[4];
    ambe_real tone_level[4];
    uint32_t rng;
} ambe_decoder;

void ambe_dec_init(ambe_decoder *d);
/* 9 bytes -> 160 samples; returns the frame kind: 'V' voice, 'R' repeat, 'E' erasure, 'T' tone, 'M' muted */
int ambe_dec_frame(ambe_decoder *d, const uint8_t in9[9], int16_t out[AMBE_N]);
/* The same for a D-STAR voice frame (9 bytes as on air); D-STAR tone frames are played as silence */
int ambe_dec_frame_dstar(ambe_decoder *d, const uint8_t in9[9], int16_t out[AMBE_N]);

/* ---- encoder (ambe_enc.c) ---- */

#define AMBE_ENC_HIST 1024   /* input history kept (samples) */

typedef struct {
    int16_t x[AMBE_ENC_HIST];    /* the latest input samples */
    long n_in;                   /* samples received */
    int32_t dc_x;                /* the input's DC blocker: the last input sample */
    int64_t dc_y;                /* and the last output, Q15 */
    /* pitch tracker */
    int32_t E[3][217];           /* E(P) of frame E_tag[k % 3], Q16 */
    long E_tag[3];
    int hist_i[2];
    int32_t hist_e[2];           /* Q16 */
    int32_t track_e;             /* Q16 */
    float last_w0, prev_p;
    int have_last;
    int prev_bands[8];
    /* voice activity */
    float floor_db, peak_db;
    int have_level, last_raw;
    /* quantizer: the decoder mirror */
    ambe_parms qcur, qprev;
    int dstar;                   /* D-STAR's AMBE 3600x2400 (ambe_enc_init_dstar()), else AMBE+2 */
} ambe_encoder;

void ambe_enc_init(ambe_encoder *e);
/* the same encoder for D-STAR (AMBE 3600x2400: the frames as sent; no speech: D-STAR's standard silence frame) */
void ambe_enc_init_dstar(ambe_encoder *e);
/* 160 input samples in; a frame out (returns 1) once the look-ahead is there: the output lags the input by
   AMBE_ENC_DELAY frames. At the end, push AMBE_ENC_DELAY frames of zeros to get the last ones. `w` is the
   caller-owned work scratch (ambe_work); no mutable file-scope state is used. */
#define AMBE_ENC_DELAY 1
int ambe_enc_frame(ambe_encoder *e, ambe_work *w, const int16_t in[AMBE_N], uint8_t out9[9]);

/* profiling (-DAMBE_PROFILE): the user defines both; ambe_enc.c adds APB clocks a step into ambe_prof[] */
#define AMBE_PROF_N 24
#ifdef AMBE_PROFILE
uint32_t ambe_now(void);
extern uint32_t ambe_prof[AMBE_PROF_N];
#endif

#endif
