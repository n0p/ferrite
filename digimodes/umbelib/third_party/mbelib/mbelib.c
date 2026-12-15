/*
 * Copyright (C) 2010 mbelib Author
 * GPG Key ID: 0xEA5EFE2C (9E7A 5527 9CDC EBF7 BF1B  D772 4F98 E863 EA5E FE2C)
 *
 * Permission to use, copy, modify, and/or distribute this software for any
 * purpose with or without fee is hereby granted, provided that the above
 * copyright notice and this permission notice appear in all copies.
 *
 * THE SOFTWARE IS PROVIDED "AS IS" AND ISC DISCLAIMS ALL WARRANTIES WITH
 * REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY
 * AND FITNESS.  IN NO EVENT SHALL ISC BE LIABLE FOR ANY SPECIAL, DIRECT,
 * INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
 * LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE
 * OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
 * PERFORMANCE OF THIS SOFTWARE.
 */

#include <math.h>

#include "mbelib.h"
#include "mbelib_const.h"

/*
 * Local changes for umbelib (private RT-950 Pro voice experiment):
 *  - the PRNG seed is caller-owned and passed explicitly (no globals);
 *  - the synthesis and spectral enhancement cosine calls are evaluated with
 *    a per-harmonic complex rotor recurrence (sinf/cosf only once per
 *    oscillator) instead of one cosf() per sample and harmonic;
 *  - logf()/expf()/sqrtf() are used in the parameter decoder.
 */

/**
 * \return A pseudo-random float between [0.0, 1.0].
 * See http://www.azillionmonkeys.com/qed/random.html for further improvements
 */
static inline __attribute__ ((always_inline)) float
mbe_rand (unsigned int *seed)
{
  *seed = (*seed) * 1664525u + 1013904223u;
  return (float) (((*seed) >> 8) & 0xFFFFFFu) / 16777216.0f;
}

/**
 * \return A pseudo-random float between [-pi, +pi].
 */
static inline __attribute__ ((always_inline)) float
mbe_rand_phase (unsigned int *seed)
{
  return mbe_rand (seed) * (((float) M_PI) * 2.0F) - ((float) M_PI);
}

/*
 * Cosine oscillator: c0 = cos(phase), c1 = cos(phase + step), k = 2 cos(step).
 * The Chebyshev recurrence c(n+1) = k*c(n) - c(n-1) needs one multiply and one
 * subtract per sample instead of a libm cosf() (and only 3 flops of state).
 */
typedef struct
{
  float c0, c1;
  float k;
} mbe_osc;

/* Out of line: with UMBELIB_UVQ=3 in the firmware the synthesis keeps its
 * oscillators in scalars, and these init helpers would be inlined many times
 * over; a single shared copy keeps mbe_synthesizeSpeechf small and its stack
 * frame short. */
static __attribute__ ((noinline)) void
mbe_osc_init (mbe_osc * o, float phase, float step)
{
  o->c0 = cosf (phase);
  o->c1 = cosf (phase + step);
  o->k = (float) 2.0 * cosf (step);
}

static inline __attribute__ ((always_inline)) float
mbe_osc_next (mbe_osc * o)
{
  float out = o->c0;
  float c2 = o->k * o->c1 - o->c0;
  o->c0 = o->c1;
  o->c1 = c2;
  return out;
}

/* Fast fixed-size uvq=3 unvoiced mixes: the three oscillators stay in local
 * scalars (registers) across the 160-sample loop instead of an indexed array
 * and a runtime loop. */
static inline __attribute__ ((always_inline)) float
mbe_mix3_clean (mbe_osc * a, mbe_osc * b, mbe_osc * c)
{
  float s = mbe_osc_next (a);
  s = s + mbe_osc_next (b);
  s = s + mbe_osc_next (c);
  return s;
}

static inline __attribute__ ((always_inline)) float
mbe_mix3_noise (mbe_osc * a, mbe_osc * b, mbe_osc * c, float amp,
                unsigned int *seed)
{
  float s = mbe_osc_next (a);
  s = s + amp * mbe_rand (seed);
  s = s + mbe_osc_next (b);
  s = s + amp * mbe_rand (seed);
  s = s + mbe_osc_next (c);
  s = s + amp * mbe_rand (seed);
  return s;
}

static __attribute__ ((noinline)) void
mbe_unvoiced3_init (mbe_osc * o0, mbe_osc * o1, mbe_osc * o2,
                    float base, int l, float uvstep, float uvoffset,
                    unsigned int *seed)
{
  float rp = mbe_rand_phase (seed);
  mbe_osc_init (o0, rp,
                base * ((float) l + ((float) 0 * uvstep) - uvoffset));
  rp = mbe_rand_phase (seed);
  mbe_osc_init (o1, rp,
                base * ((float) l + ((float) 1 * uvstep) - uvoffset));
  rp = mbe_rand_phase (seed);
  mbe_osc_init (o2, rp,
                base * ((float) l + ((float) 2 * uvstep) - uvoffset));
}

#define MBE_MAX_UVQ 64

void
mbe_printVersion (char *str)
{
  const char *v = MBELIB_VERSION;
  int i = 0;
  while (v[i])
    {
      str[i] = v[i];
      i++;
    }
  str[i] = 0;
}

void
mbe_moveMbeParms (mbe_parms * cur_mp, mbe_parms * prev_mp)
{

  int l;

  prev_mp->w0 = cur_mp->w0;
  prev_mp->L = cur_mp->L;
  prev_mp->K = cur_mp->K;       // necessary?
  prev_mp->Ml[0] = (float) 0;
  prev_mp->gamma = cur_mp->gamma;
  prev_mp->repeat = cur_mp->repeat;
  for (l = 0; l <= 56; l++)
    {
      prev_mp->Ml[l] = cur_mp->Ml[l];
      prev_mp->Vl[l] = cur_mp->Vl[l];
      prev_mp->log2Ml[l] = cur_mp->log2Ml[l];
      prev_mp->PHIl[l] = cur_mp->PHIl[l];
      prev_mp->PSIl[l] = cur_mp->PSIl[l];
    }
}

void
mbe_useLastMbeParms (mbe_parms * cur_mp, mbe_parms * prev_mp)
{

  int l;

  cur_mp->w0 = prev_mp->w0;
  cur_mp->L = prev_mp->L;
  cur_mp->K = prev_mp->K;       // necessary?
  cur_mp->Ml[0] = (float) 0;
  cur_mp->gamma = prev_mp->gamma;
  cur_mp->repeat = prev_mp->repeat;
  for (l = 0; l <= 56; l++)
    {
      cur_mp->Ml[l] = prev_mp->Ml[l];
      cur_mp->Vl[l] = prev_mp->Vl[l];
      cur_mp->log2Ml[l] = prev_mp->log2Ml[l];
      cur_mp->PHIl[l] = prev_mp->PHIl[l];
      cur_mp->PSIl[l] = prev_mp->PSIl[l];
    }
}

void
mbe_initMbeParms (mbe_parms * cur_mp, mbe_parms * prev_mp,
                  mbe_parms * prev_mp_enhanced)
{

  int l;

  prev_mp->w0 = 0.09378;
  prev_mp->L = 30;
  prev_mp->K = 10;
  prev_mp->gamma = (float) 0;
  for (l = 0; l <= 56; l++)
    {
      prev_mp->Ml[l] = (float) 0;
      prev_mp->Vl[l] = 0;
      prev_mp->log2Ml[l] = (float) 0;   // log2 of 1 == 0
      prev_mp->PHIl[l] = (float) 0;
      prev_mp->PSIl[l] = (M_PI / (float) 2);
    }
  prev_mp->repeat = 0;
  mbe_moveMbeParms (prev_mp, cur_mp);
  mbe_moveMbeParms (prev_mp, prev_mp_enhanced);
}

void
mbe_spectralAmpEnhance (mbe_parms * cur_mp)
{

  float Rm0, Rm1, R2m0, R2m1, Wl[57], cos_wl[57];
  int l;
  float sum, gamma, M;
  mbe_osc o;

  /* cos(w0 * l) for l=1..L from one rotor */
  mbe_osc_init (&o, cur_mp->w0, cur_mp->w0);
  for (l = 1; l <= cur_mp->L; l++)
    {
      cos_wl[l] = mbe_osc_next (&o);
    }

  Rm0 = 0;
  Rm1 = 0;
  for (l = 1; l <= cur_mp->L; l++)
    {
      Rm0 = Rm0 + (cur_mp->Ml[l] * cur_mp->Ml[l]);
      Rm1 = Rm1 + ((cur_mp->Ml[l] * cur_mp->Ml[l]) * cos_wl[l]);
    }

  R2m0 = (Rm0 * Rm0);
  R2m1 = (Rm1 * Rm1);

  for (l = 1; l <= cur_mp->L; l++)
    {
      if (cur_mp->Ml[l] != 0)
        {
          float base = ((((float) 0.96 * M_PI * ((R2m0 + R2m1) - ((float) 2 * Rm0 * Rm1 * cos_wl[l]))) / (cur_mp->w0 * Rm0 * (R2m0 - R2m1))));
          if (base <= 0.0f)
            base = 0.0f;
          Wl[l] = sqrtf (cur_mp->Ml[l]) * sqrtf (sqrtf (base));

          if ((8 * l) <= cur_mp->L)
            {
            }
          else if (Wl[l] > 1.2)
            {
              cur_mp->Ml[l] = 1.2 * cur_mp->Ml[l];
            }
          else if (Wl[l] < 0.5)
            {
              cur_mp->Ml[l] = 0.5 * cur_mp->Ml[l];
            }
          else
            {
              cur_mp->Ml[l] = Wl[l] * cur_mp->Ml[l];
            }
        }
    }

  // generate scaling factor
  sum = 0;
  for (l = 1; l <= cur_mp->L; l++)
    {
      M = cur_mp->Ml[l];
      if (M < 0)
        {
          M = -M;
        }
      sum += (M * M);
    }
  if (sum == 0)
    {
      gamma = (float) 1.0;
    }
  else
    {
      gamma = sqrtf (Rm0 / sum);
    }

  // apply scaling factor
  for (l = 1; l <= cur_mp->L; l++)
    {
      cur_mp->Ml[l] = gamma * cur_mp->Ml[l];
    }
}

void
mbe_synthesizeSilencef (float *aout_buf)
{

  int n;
  float *aout_buf_p;

  aout_buf_p = aout_buf;
  for (n = 0; n < 160; n++)
    {
      *aout_buf_p = (float) 0;
      aout_buf_p++;
    }
}

void
mbe_synthesizeSilence (short *aout_buf)
{

  int n;
  short *aout_buf_p;

  aout_buf_p = aout_buf;
  for (n = 0; n < 160; n++)
    {
      *aout_buf_p = (short) 0;
      aout_buf_p++;
    }
}

void
mbe_synthesizeSpeechf (float *aout_buf, mbe_parms * cur_mp,
                       mbe_parms * prev_mp, int uvquality,
                       unsigned int *rand_seed)
{

  int i, l, n, maxl;
  float *Ss, loguvquality;
  float C1, C2, C3, C4;
  int numUv;
  float cw0, pw0, cw0l, pw0l;
  float uvsine, uvrand, uvthreshold, uvthresholdf;
  float uvstep, uvoffset;
  float qfactor;

  const int N = 160;

  uvthresholdf = (float) 2700;
  uvthreshold = ((uvthresholdf * M_PI) / (float) 4000);

  // voiced/unvoiced/gain settings
  uvsine = (float) 1.3591409 * M_E;
  uvrand = (float) 2.0;

#ifdef UMBELIB_UVQ
  uvquality = UMBELIB_UVQ;
#endif

  if ((uvquality < 1) || (uvquality > MBE_MAX_UVQ))
    {
      uvquality = 3;
    }

  // calculate loguvquality
  if (uvquality == 1)
    {
      loguvquality = (float) 1 / M_E;
    }
  else
    {
      loguvquality = logf ((float) uvquality) / (float) uvquality;
    }

  // calculate unvoiced step and offset values
  uvstep = (float) 1.0 / (float) uvquality;
  qfactor = loguvquality;
  uvoffset = (uvstep * (float) (uvquality - 1)) / (float) 2;

  // count number of unvoiced bands
  numUv = 0;
  for (l = 1; l <= cur_mp->L; l++)
    {
      if (cur_mp->Vl[l] == 0)
        {
          numUv++;
        }
    }

  cw0 = cur_mp->w0;
  pw0 = prev_mp->w0;

  // init aout_buf
  Ss = aout_buf;
  for (n = 0; n < N; n++)
    {
      *Ss = (float) 0;
      Ss++;
    }

  // eq 128 and 129
  if (cur_mp->L > prev_mp->L)
    {
      maxl = cur_mp->L;
      for (l = prev_mp->L + 1; l <= maxl; l++)
        {
          prev_mp->Ml[l] = (float) 0;
          prev_mp->Vl[l] = 1;
        }
    }
  else
    {
      maxl = prev_mp->L;
      for (l = cur_mp->L + 1; l <= maxl; l++)
        {
          cur_mp->Ml[l] = (float) 0;
          cur_mp->Vl[l] = 1;
        }
    }

  // update phil from eq 139,140
  for (l = 1; l <= 56; l++)
    {
      cur_mp->PSIl[l] =
        prev_mp->PSIl[l] + ((pw0 + cw0) * ((float) (l * N) / (float) 2));
      if (l <= (int) (cur_mp->L / 4))
        {
          cur_mp->PHIl[l] = cur_mp->PSIl[l];
        }
      else
        {
          cur_mp->PHIl[l] =
            cur_mp->PSIl[l] + ((numUv * mbe_rand_phase (rand_seed)) /
                               cur_mp->L);
        }
    }

  for (l = 1; l <= maxl; l++)
    {
      cw0l = (cw0 * (float) l);
      pw0l = (pw0 * (float) l);
      if ((cur_mp->Vl[l] == 0) && (prev_mp->Vl[l] == 1))
        {
          Ss = aout_buf;
          if (uvquality == 3)
            {
              mbe_osc v1, u0, u1, u2;
              int high = (cw0l > uvthreshold);
              float amp = high ? ((cw0l - uvthreshold) * uvrand) : (float) 0.0;
              mbe_osc_init (&v1, prev_mp->PHIl[l], pw0l);
              mbe_unvoiced3_init (&u0, &u1, &u2, cw0, l, uvstep, uvoffset,
                                  rand_seed);
              for (n = 0; n < N; n++)
                {
                  // eq 131
                  C1 = Ws[n + N] * prev_mp->Ml[l] * mbe_osc_next (&v1);
                  if (high)
                    C3 = mbe_mix3_noise (&u0, &u1, &u2, amp, rand_seed);
                  else
                    C3 = mbe_mix3_clean (&u0, &u1, &u2);
                  C3 = C3 * uvsine * Ws[n] * cur_mp->Ml[l] * qfactor;
                  *Ss = *Ss + C1 + C3;
                  Ss++;
                }
            }
          else
            {
              mbe_osc v1;
              mbe_osc u[MBE_MAX_UVQ];
              mbe_osc_init (&v1, prev_mp->PHIl[l], pw0l);
              // init random phase
              for (i = 0; i < uvquality; i++)
                {
                  float rp = mbe_rand_phase (rand_seed);
                  mbe_osc_init (&u[i], rp,
                                cw0 * ((float) l +
                                       ((float) i * uvstep) - uvoffset));
                }
              for (n = 0; n < N; n++)
                {
                  // eq 131
                  C1 = Ws[n + N] * prev_mp->Ml[l] * mbe_osc_next (&v1);
                  C3 = 0;
                  // unvoiced multisine mix
                  for (i = 0; i < uvquality; i++)
                    {
                      C3 = C3 + mbe_osc_next (&u[i]);
                      if (cw0l > uvthreshold)
                        {
                          C3 =
                            C3 + ((cw0l - uvthreshold) * uvrand *
                                  mbe_rand (rand_seed));
                        }
                    }
                  C3 = C3 * uvsine * Ws[n] * cur_mp->Ml[l] * qfactor;
                  *Ss = *Ss + C1 + C3;
                  Ss++;
                }
            }
        }
      else if ((cur_mp->Vl[l] == 1) && (prev_mp->Vl[l] == 0))
        {
          Ss = aout_buf;
          if (uvquality == 3)
            {
              mbe_osc v1, u0, u1, u2;
              int high = (pw0l > uvthreshold);
              float amp = high ? ((pw0l - uvthreshold) * uvrand) : (float) 0.0;
              mbe_osc_init (&v1,
                            (cw0l * (float) (0 - N)) + cur_mp->PHIl[l], cw0l);
              mbe_unvoiced3_init (&u0, &u1, &u2, pw0, l, uvstep, uvoffset,
                                  rand_seed);
              for (n = 0; n < N; n++)
                {
                  // eq 132
                  C1 = Ws[n] * cur_mp->Ml[l] * mbe_osc_next (&v1);
                  if (high)
                    C3 = mbe_mix3_noise (&u0, &u1, &u2, amp, rand_seed);
                  else
                    C3 = mbe_mix3_clean (&u0, &u1, &u2);
                  C3 = C3 * uvsine * Ws[n + N] * prev_mp->Ml[l] * qfactor;
                  *Ss = *Ss + C1 + C3;
                  Ss++;
                }
            }
          else
            {
              mbe_osc v1;
              mbe_osc u[MBE_MAX_UVQ];
              mbe_osc_init (&v1,
                            (cw0l * (float) (0 - N)) + cur_mp->PHIl[l], cw0l);
              // init random phase
              for (i = 0; i < uvquality; i++)
                {
                  float rp = mbe_rand_phase (rand_seed);
                  mbe_osc_init (&u[i], rp,
                                pw0 * ((float) l +
                                       ((float) i * uvstep) - uvoffset));
                }
              for (n = 0; n < N; n++)
                {
                  // eq 132
                  C1 = Ws[n] * cur_mp->Ml[l] * mbe_osc_next (&v1);
                  C3 = 0;
                  // unvoiced multisine mix
                  for (i = 0; i < uvquality; i++)
                    {
                      C3 = C3 + mbe_osc_next (&u[i]);
                      if (pw0l > uvthreshold)
                        {
                          C3 =
                            C3 + ((pw0l - uvthreshold) * uvrand *
                                  mbe_rand (rand_seed));
                        }
                    }
                  C3 = C3 * uvsine * Ws[n + N] * prev_mp->Ml[l] * qfactor;
                  *Ss = *Ss + C1 + C3;
                  Ss++;
                }
            }
        }
      else if ((cur_mp->Vl[l] == 1) || (prev_mp->Vl[l] == 1))
        {
          mbe_osc v1;
          mbe_osc v2;
          Ss = aout_buf;
          mbe_osc_init (&v1, prev_mp->PHIl[l], pw0l);
          mbe_osc_init (&v2,
                        (cw0l * (float) (0 - N)) + cur_mp->PHIl[l], cw0l);
          for (n = 0; n < N; n++)
            {
              // eq 133-1
              C1 = Ws[n + N] * prev_mp->Ml[l] * mbe_osc_next (&v1);
              // eq 133-2
              C2 = Ws[n] * cur_mp->Ml[l] * mbe_osc_next (&v2);
              *Ss = *Ss + C1 + C2;
              Ss++;
            }
        }
      else if (uvquality == 3)
        {
          mbe_osc p0, p1, p2, c0, c1, c2;
          int p_high = (pw0l > uvthreshold);
          int c_high = (cw0l > uvthreshold);
          float p_amp =
            p_high ? ((pw0l - uvthreshold) * uvrand) : (float) 0.0;
          float c_amp =
            c_high ? ((cw0l - uvthreshold) * uvrand) : (float) 0.0;
          Ss = aout_buf;
          mbe_unvoiced3_init (&p0, &p1, &p2, pw0, l, uvstep, uvoffset,
                              rand_seed);
          mbe_unvoiced3_init (&c0, &c1, &c2, cw0, l, uvstep, uvoffset,
                              rand_seed);
          for (n = 0; n < N; n++)
            {
              if (p_high)
                C3 = mbe_mix3_noise (&p0, &p1, &p2, p_amp, rand_seed);
              else
                C3 = mbe_mix3_clean (&p0, &p1, &p2);
              C3 = C3 * uvsine * Ws[n + N] * prev_mp->Ml[l] * qfactor;
              if (c_high)
                C4 = mbe_mix3_noise (&c0, &c1, &c2, c_amp, rand_seed);
              else
                C4 = mbe_mix3_clean (&c0, &c1, &c2);
              C4 = C4 * uvsine * Ws[n] * cur_mp->Ml[l] * qfactor;
              *Ss = *Ss + C3 + C4;
              Ss++;
            }
        }
      else
        {
          mbe_osc u[MBE_MAX_UVQ];
          mbe_osc u2[MBE_MAX_UVQ];
          Ss = aout_buf;
          // init random phase
          for (i = 0; i < uvquality; i++)
            {
              float rp = mbe_rand_phase (rand_seed);
              mbe_osc_init (&u[i], rp,
                            pw0 * ((float) l +
                                   ((float) i * uvstep) - uvoffset));
            }
          // init random phase
          for (i = 0; i < uvquality; i++)
            {
              float rp = mbe_rand_phase (rand_seed);
              mbe_osc_init (&u2[i], rp,
                            cw0 * ((float) l +
                                   ((float) i * uvstep) - uvoffset));
            }
          for (n = 0; n < N; n++)
            {
              C3 = 0;
              // unvoiced multisine mix
              for (i = 0; i < uvquality; i++)
                {
                  C3 = C3 + mbe_osc_next (&u[i]);
                  if (pw0l > uvthreshold)
                    {
                      C3 =
                        C3 + ((pw0l - uvthreshold) * uvrand *
                              mbe_rand (rand_seed));
                    }
                }
              C3 = C3 * uvsine * Ws[n + N] * prev_mp->Ml[l] * qfactor;
              C4 = 0;
              // unvoiced multisine mix
              for (i = 0; i < uvquality; i++)
                {
                  C4 = C4 + mbe_osc_next (&u2[i]);
                  if (cw0l > uvthreshold)
                    {
                      C4 =
                        C4 + ((cw0l - uvthreshold) * uvrand *
                              mbe_rand (rand_seed));
                    }
                }
              C4 = C4 * uvsine * Ws[n] * cur_mp->Ml[l] * qfactor;
              *Ss = *Ss + C3 + C4;
              Ss++;
            }
        }
    }
}

void
mbe_synthesizeSpeech (short *aout_buf, mbe_parms * cur_mp,
                      mbe_parms * prev_mp, int uvquality,
                      unsigned int *rand_seed)
{
  float float_buf[160];

  mbe_synthesizeSpeechf (float_buf, cur_mp, prev_mp, uvquality, rand_seed);
  mbe_floattoshort (float_buf, aout_buf);
}

void
mbe_floattoshort (float *float_buf, short *aout_buf)
{

  short *aout_buf_p;
  float *float_buf_p;
  int i;
  float audio;

  aout_buf_p = aout_buf;
  float_buf_p = float_buf;
  for (i = 0; i < 160; i++)
    {
      audio = 7 * *float_buf_p;
      if (audio > 32760)
        {
          audio = 32760;
        }
      else if (audio < -32760)
        {
          audio = -32760;
        }
      *aout_buf_p = (short) (audio);
      aout_buf_p++;
      float_buf_p++;
    }
}
