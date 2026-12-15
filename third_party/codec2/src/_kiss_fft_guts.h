/*
Copyright (c) 2003-2010, Mark Borgerding

All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

    * Redistributions of source code must retain the above copyright notice,
this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above copyright notice,
this list of conditions and the following disclaimer in the documentation and/or
other materials provided with the distribution.
    * Neither the author nor the names of any contributors may be used to
endorse or promote products derived from this software without specific prior
written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
*/

/* Friedly trimmed for ucodec2: float only, no allocation. */
#include "kiss_fft.h"

#define S_MUL(a, b) ((a) * (b))
#define C_MUL(m, a, b)                     \
  do {                                     \
    (m).r = (a).r * (b).r - (a).i * (b).i; \
    (m).i = (a).r * (b).i + (a).i * (b).r; \
  } while (0)
#define C_FIXDIV(c, div) /* NOOP */
#define C_MULBYSCALAR(c, s) \
  do {                      \
    (c).r *= (s);           \
    (c).i *= (s);           \
  } while (0)

#define C_ADD(res, a, b)       \
  do {                         \
    (res).r = (a).r + (b).r;   \
    (res).i = (a).i + (b).i;   \
  } while (0)
#define C_SUB(res, a, b)       \
  do {                         \
    (res).r = (a).r - (b).r;   \
    (res).i = (a).i - (b).i;   \
  } while (0)
#define C_ADDTO(res, a)        \
  do {                         \
    (res).r += (a).r;          \
    (res).i += (a).i;          \
  } while (0)

#define C_SUBFROM(res, a)      \
  do {                         \
    (res).r -= (a).r;          \
    (res).i -= (a).i;          \
  } while (0)

#define HALF_OF(x) ((x) * .5)
