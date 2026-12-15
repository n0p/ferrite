/*
  Codec 2 1.2.0 public header, trimmed for ucodec2 (Ferrite private fork).
  Only mode 3200 is built; the state is caller-provided (see codec2_internal.h
  and the ucodec2_* entry points).
*/
#ifndef __CODEC2__
#define __CODEC2__
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CODEC2_MODE_3200 0

struct CODEC2;

/* Caller-provided state (sizeof(struct CODEC2) is reported by the Rust
 * wrapper).  Initialise once before encode/decode. */
void ucodec2_init(struct CODEC2 *c2);
void ucodec2_encode(struct CODEC2 *c2, unsigned char bits[8],
                    const short speech[160]);
void ucodec2_decode(struct CODEC2 *c2, const unsigned char bits[8],
                    short speech[160]);
unsigned ucodec2_state_size(void);

#ifdef __cplusplus
}
#endif

#endif
