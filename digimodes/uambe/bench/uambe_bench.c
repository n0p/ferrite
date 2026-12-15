/* Bare-metal benchmark entry for qemu-arm -cpu cortex-m4 (Linux user syscalls).
 * Same method as the umbelib/codec2 spike: init + one look-ahead frame as
 * setup, then NF calls that each encode one frame; the caller subtracts NF=0.
 */
#include <stdint.h>
#include <stddef.h>
#include "ambe.h"

#ifndef NF
#define NF 0
#endif
#ifndef PATTERN
#define PATTERN 0 /* 0 sine 400 Hz, 1 noise, 2 silence, 3 complex tone+noise */
#endif

static ambe_encoder enc;
static ambe_work enc_work;
static int16_t frames[12][AMBE_N];
static volatile int sink;

/* 400 Hz (period 20) and 1000 Hz (period 8) at 8 kHz, amplitude 12000. */
static const int16_t S400[20] = {
    0, 3708, 7053, 9708, 11413, 12000, 11413, 9708, 7053, 3708,
    0, -3708, -7053, -9708, -11413, -12000, -11413, -9708, -7053, -3708};
static const int16_t S1000[8] = {0, 8485, 12000, 8485, 0, -8485, -12000, -8485};

static void fill_frames(void)
{
    uint32_t rng = 0x2545F491u;
    for (int k = 0; k < 12; k++) {
        for (int i = 0; i < AMBE_N; i++) {
            rng = rng * 1664525u + 1013904223u;
            int noise = (int)((rng >> 16) % 24001u) - 12000;
            int v = 0;
            if (PATTERN == 0) {
                v = S400[i % 20];
            } else if (PATTERN == 1) {
                v = noise;
            } else if (PATTERN == 2) {
                v = 0;
            } else {
                v = (S400[i % 20] * 5) / 12 + (S1000[i % 8] * 5) / 24 + noise / 16;
            }
            frames[k][i] = (int16_t)v;
        }
    }
}

static long sys_exit(long code)
{
    register long r0 asm("r0") = code;
    register long r7 asm("r7") = 1;
    asm volatile("svc 0" : "+r"(r0) : "r"(r7) : "memory");
    return r0;
}

void _start(void)
{
    fill_frames();
    ambe_enc_init(&enc);
    uint8_t out[9];
    /* Look-ahead pre-roll: the first call only buffers and returns 0. */
    ambe_enc_frame(&enc, &enc_work, frames[0], out);
    for (int n = 0; n < NF; n++) {
        int got = ambe_enc_frame(&enc, &enc_work, frames[(n + 1) % 12], out);
        sink += got + out[0];
    }
    sys_exit(0);
    for (;;) {
    }
}
