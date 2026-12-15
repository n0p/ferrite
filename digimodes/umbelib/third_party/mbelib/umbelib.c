#include "umbelib.h"

void
umbelib_init (umbelib_state * s)
{
  s->rand_seed = 1u;
  mbe_initMbeParms (&s->cur, &s->prev, &s->prev_enhanced);
}

void
umbelib_decode (umbelib_state * s, const unsigned char ambe_d[49],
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
                           &s->cur, &s->prev, &s->prev_enhanced,
                           uvquality, &s->rand_seed);
}

unsigned int
umbelib_state_size (void)
{
  return (unsigned int) sizeof (umbelib_state);
}
