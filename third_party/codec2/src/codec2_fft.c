/*
 * codec2_fft.c -- trimmed for ucodec2: the FFT configurations are const static
 * tables (ucodec2_tables.h) and the real FFT's scratch buffer lives in the
 * codec state, so there is nothing to allocate or free here.
 */
#include "codec2_fft.h"
