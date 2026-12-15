/*
 * Host-test wrapper for the double-precision reference encoder
 * (tests/reference, copied from upstream c/ref; all ambe_* and table symbols
 * are renamed ref_* by the host build flags in build.rs).
 */
#include "ambe.h"

unsigned int ref_ambe_state_size(void)
{
    return (unsigned int)sizeof(ambe_encoder);
}

void ref_ambe_init(ambe_encoder *e)
{
    ambe_enc_init(e);
}

int ref_ambe_frame(ambe_encoder *e, const int16_t in[AMBE_N], uint8_t out9[9])
{
    return ambe_enc_frame(e, in, out9);
}
