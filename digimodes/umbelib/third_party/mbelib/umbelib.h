/*
 * Thin allocation-free wrapper around the trimmed mbelib AMBE 2450 decoder.
 * The caller owns all state (three mbe_parms and the PRNG seed); nothing is
 * allocated and there are no globals.
 */
#ifndef _UMBELIB_H
#define _UMBELIB_H

#include "mbelib.h"

typedef struct
{
  mbe_parms cur;
  mbe_parms prev;
  mbe_parms prev_enhanced;
  unsigned int rand_seed;
} umbelib_state;

void umbelib_init (umbelib_state * s);
void umbelib_decode (umbelib_state * s, const unsigned char ambe_d[49],
                     short pcm[160], int uvquality);
unsigned int umbelib_state_size (void);

#endif
