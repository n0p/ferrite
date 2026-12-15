/* Host test wrapper for the untouched spike mbelib (all mbe_* symbols are
 * renamed ref_mbe_* by the host build flags, see build.rs). */
#include "mbelib.h"

typedef struct
{
  mbe_parms cur;
  mbe_parms prev;
  mbe_parms prev_enhanced;
} ref_state;

void
ref_init (ref_state * s)
{
  mbe_initMbeParms (&s->cur, &s->prev, &s->prev_enhanced);
}

void
ref_decode (ref_state * s, const unsigned char ambe_d[49],
            short pcm[160], int uvquality)
{
  int errs = 0, errs2 = 0;
  char err_str[16];
  char d[49];
  int i;

  for (i = 0; i < 49; i++)
    {
      d[i] = (char) ambe_d[i];
    }
  mbe_processAmbe2450Data (pcm, &errs, &errs2, err_str, d,
                           &s->cur, &s->prev, &s->prev_enhanced, uvquality);
}

unsigned int
ref_state_size (void)
{
  return (unsigned int) sizeof (ref_state);
}
