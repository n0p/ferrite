/*
 * Thin wrapper for the fixed-point AMBE+2 encoder (third_party/ambe).  The
 * caller owns the ambe_encoder state; the wrapper gives Rust stable entry
 * points and reports the C struct's size.  The upstream symbols of the
 * vocoder are renamed uambe_* at compile time (build.rs) so its mbelib-derived
 * tables do not collide with umbelib's in the same firmware image.
 */
#include "ambe.h"

_Static_assert(sizeof(ambe_work) == 10968, "ambe_work size changed");

void uambe_init(ambe_encoder *e)
{
    ambe_enc_init(e);
}

int uambe_encode(ambe_encoder *e, ambe_work *w, const int16_t in[AMBE_N], uint8_t out9[9])
{
    return ambe_enc_frame(e, w, in, out9);
}

unsigned int uambe_state_size(void)
{
    return (unsigned int)sizeof(ambe_encoder);
}

unsigned int uambe_work_size(void)
{
    return (unsigned int)sizeof(ambe_work);
}
