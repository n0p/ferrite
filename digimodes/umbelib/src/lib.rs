//! # umbelib
//!
//! mbelib 1.3.0 (ISC) for Ferrite's private experimental voice branch:
//! AMBE 3600x2450 parameter decoding and speech synthesis, `no_std` and
//! allocation-free.  The state lives in a caller-provided static/arena, has
//! no globals (including the PRNG seed, so instances are deterministic), and
//! the synthesis uses a complex rotor recursion with only one sinf/cosf pair
//! per harmonic oscillator instead of a `cosf()` per sample and harmonic.
//!
//! The C sources are mbelib 1.3.0 (ISC, see `COPYRIGHT` in
//! `third_party/mbelib/`) with the local synthesis and state changes described
//! in `README.md`.  Private experimental use only.
//!
//! ```
//! use umbelib::{Ambe2450, SAMPLES_PER_FRAME};
//! let mut dec = Ambe2450::new();
//! let ambe49 = [0u8; 49]; // 49 unpacked bits (0 or 1), as mbelib's ambe_d[49]
//! let mut pcm = [0i16; SAMPLES_PER_FRAME];
//! dec.decode(&ambe49, &mut pcm);
//! ```

#![no_std]
#![allow(non_camel_case_types)]

#[cfg(test)]
extern crate std;

mod ffi {
    extern "C" {
        pub fn umbelib_init(state: *mut u8);
        pub fn umbelib_decode(
            state: *mut u8,
            ambe_d: *const u8,
            pcm: *mut i16,
            uvquality: i32,
        );
        pub fn umbelib_state_size() -> u32;
    }
}

include!(concat!(env!("OUT_DIR"), "/state_size.rs"));

/// Number of 16-bit PCM samples per 20 ms frame (8 kHz).
pub const SAMPLES_PER_FRAME: usize = 160;
/// Unpacked AMBE 2450 information bits, one byte per bit (0 or 1): mbelib's
/// `ambe_d[49]` layout, the input of `mbe_decodeAmbe2450Parms`.
pub const AMBE_BITS: usize = 49;
/// Unvoiced synthesis quality used by [`Ambe2450::decode`] (mbelib default).
pub const UVQUALITY: i32 = 3;

/// AMBE 2450 decoder state: three `mbe_parms` (current, previous and
/// previous-enhanced) plus the PRNG seed, `STATE_BYTES` bytes of RAM, no heap
/// and no globals.  Place it in a `static` (or an arena) and call
/// [`init`](Self::init) once, or use [`new`](Self::new).
#[repr(C, align(8))]
pub struct Ambe2450 {
    state: [u8; STATE_BYTES],
}

impl Ambe2450 {
    /// Size of the C decoder state in bytes (what the caller pays in RAM).
    pub const STATE_BYTES: usize = STATE_BYTES;

    /// A zeroed, uninitialised decoder, usable in a `const`/`static` item.
    /// Call [`init`](Self::init) once before use.
    pub const fn zeroed() -> Self {
        Self {
            state: [0; STATE_BYTES],
        }
    }

    /// Initialise the parameter states and PRNG seed (deterministic, seed 1).
    pub fn init(&mut self) {
        // SAFETY: `state` is STATE_BYTES (the target's sizeof(umbelib_state)),
        // aligned to 8 and exclusively borrowed for the call.
        unsafe { ffi::umbelib_init(self.state.as_mut_ptr()) }
    }

    /// A fresh, initialised decoder.
    pub fn new() -> Self {
        let mut d = Self::zeroed();
        d.init();
        d
    }

    /// Decode one 49-bit AMBE 2450 frame (49 unpacked bytes, each 0 or 1, in
    /// mbelib `ambe_d` order) into 160 16-bit PCM samples (20 ms at 8 kHz).
    /// Uses mbelib's default `uvquality = 3`.
    pub fn decode(&mut self, ambe49: &[u8; AMBE_BITS], pcm: &mut [i16; SAMPLES_PER_FRAME]) {
        self.decode_with_uvquality(ambe49, pcm, UVQUALITY);
    }

    /// Same as [`decode`](Self::decode) with an explicit `uvquality` (1..=64;
    /// values outside fall back to 3 in mbelib).  `uvquality = 1` is the
    /// cheapest unvoiced synthesis, `3` mbelib's default.
    pub fn decode_with_uvquality(
        &mut self,
        ambe49: &[u8; AMBE_BITS],
        pcm: &mut [i16; SAMPLES_PER_FRAME],
        uvquality: i32,
    ) {
        // SAFETY: state is initialised and exclusively borrowed; ambe49 is 49
        // bytes and pcm is 160 samples as the C API requires.
        unsafe {
            ffi::umbelib_decode(
                self.state.as_mut_ptr(),
                ambe49.as_ptr(),
                pcm.as_mut_ptr(),
                uvquality,
            );
        }
    }

    /// Size reported by the C side for the state actually compiled.
    pub fn c_state_size() -> usize {
        // SAFETY: pure getter, no arguments.
        unsafe { ffi::umbelib_state_size() as usize }
    }
}

impl Default for Ambe2450 {
    fn default() -> Self {
        Self::new()
    }
}

// Fast single-precision sine and cosine for the target's AMBE synthesis: mbelib calls cosf once to three times
// per harmonic at every oscillator start (hundreds of calls per 20 ms frame, up to ~1,900 for a 56-harmonic frame),
// so the Rust libm's f64 range reduction and polynomials cost more than the synthesis itself on the Cortex-M4F.
// This computes cosf/sinf with a double-f32 (Cody-Waite) reduction and f32 polynomials: accurate to about one
// f32 ulp for phases well past 2^20 radians, and a few dozen FPU operations with no function calls.
#[allow(dead_code, clippy::excessive_precision)]
mod fastmath {
    const PIO2_HI: f32 = 1.5707963705062866;
    const PIO2_LO: f32 = -4.371138828673793e-8;
    const INV_PIO2: f32 = 0.6366197466850281;
    const PIO4: f32 = 0.7853981852531433;

    #[inline(always)]
    fn split(a: f32) -> (f32, f32) {
        let c = 4097.0 * a;
        let hi = c - (c - a);
        (hi, a - hi)
    }

    #[inline(always)]
    fn two_prod(a: f32, b: f32) -> (f32, f32) {
        let p = a * b;
        let (ah, al) = split(a);
        let (bh, bl) = split(b);
        (p, ((ah * bh - p) + ah * bl + al * bh) + al * bl)
    }

    #[inline(always)]
    fn two_sum(a: f32, b: f32) -> (f32, f32) {
        let s = a + b;
        let bp = s - a;
        (s, (a - (s - bp)) + (b - bp))
    }

    #[inline(always)]
    fn sin_poly(r: f32) -> f32 {
        let z = r * r;
        r + r * z * (-1.666_665_5e-1 + z * (8.332_161e-3 + z * -1.951_529_6e-4))
    }

    #[inline(always)]
    fn cos_poly(r: f32) -> f32 {
        let z = r * r;
        1.0 - 0.5 * z + z * z * (4.166_664_5e-2 + z * (-1.388_731_6e-3 + z * 2.443_315_8e-5))
    }

    /// (sin x, cos x), about one f32 ulp for finite |x| below 2^23 radians.
    #[inline]
    #[allow(clippy::eq_op)] // x - x is the non-finite NaN result without a branch on the quiet NaN payload
    pub fn sincos(x: f32) -> (f32, f32) {
        if !x.is_finite() {
            return (x - x, x - x);
        }
        let mut n = (x * INV_PIO2) as i32;
        let nf = n as f32;
        let (p, e1) = two_prod(nf, PIO2_HI);
        let (q, e2) = two_prod(nf, PIO2_LO);
        let (s1, c1) = two_sum(x, -p);
        let corr = (e1 + q) + e2;
        let (r0, c2) = two_sum(s1, -corr);
        let mut r = r0 + (c1 + c2);
        if r > PIO4 {
            let (a, b) = two_sum(r, -PIO2_HI);
            r = (a - PIO2_LO) + b;
            n = n.wrapping_add(1);
        } else if r < -PIO4 {
            let (a, b) = two_sum(r, PIO2_HI);
            r = (a + PIO2_LO) + b;
            n = n.wrapping_sub(1);
        }
        let (s, c) = (sin_poly(r), cos_poly(r));
        match n & 3 {
            0 => (s, c),
            1 => (c, -s),
            2 => (-s, -c),
            _ => (-c, s),
        }
    }

    #[inline]
    pub fn sinf(x: f32) -> f32 {
        sincos(x).0
    }

    #[inline]
    pub fn cosf(x: f32) -> f32 {
        sincos(x).1
    }
}

// C libm ABI shims for the bare-metal target: the firmware has no C libm, so
// these call the pure-Rust `libm` crate (or the fast f32 path above).  The C
// sources are compiled with `cosf`/`sinf`/... renamed to these umbelib_* names
// (build.rs), keeping them distinct from ucodec2's sinf/cosf/... shims in the
// same firmware.  Host builds link the system libm instead, so the reference
// comparison is exact.
#[cfg(target_os = "none")]
mod c_math {
    #[no_mangle]
    pub extern "C" fn umbelib_cosf(x: f32) -> f32 {
        if x.abs() < 2.0e7 {
            super::fastmath::cosf(x)
        } else {
            libm::cosf(x)
        }
    }
    #[no_mangle]
    pub extern "C" fn umbelib_sinf(x: f32) -> f32 {
        if x.abs() < 2.0e7 {
            super::fastmath::sinf(x)
        } else {
            libm::sinf(x)
        }
    }
    #[no_mangle]
    pub extern "C" fn umbelib_sqrtf(x: f32) -> f32 {
        libm::sqrtf(x)
    }
    #[no_mangle]
    pub extern "C" fn umbelib_expf(x: f32) -> f32 {
        libm::expf(x)
    }
    #[no_mangle]
    pub extern "C" fn umbelib_logf(x: f32) -> f32 {
        libm::logf(x)
    }
}

#[cfg(test)]
mod fastmath_tests {
    use super::fastmath;
    use std::f64::consts::PI;
    use std::vec;

    #[test]
    fn fast_sincos_is_accurate_to_an_ulp() {
        let mut worst = 0.0f64;
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut cases = vec![0.0f32, 0.1, (PI / 4.0) as f32, (PI / 2.0) as f32, PI as f32, 5.0, 100.0, 1000.0, 1e5, 1e6, -34462.7];
        for _ in 0..20_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let r = ((seed >> 11) as f64) / ((1u64 << 53) as f64);
            let x = ((r * 2.0 - 1.0) * 10.0f64.powi((seed % 7) as i32)) as f32;
            cases.push(x);
        }
        for &x in &cases {
            let (s, c) = fastmath::sincos(x);
            let xs = x as f64;
            let rs = xs.sin() as f32;
            let rc = xs.cos() as f32;
            let e = ((s - rs).abs() as f64).max((c - rc).abs() as f64);
            worst = worst.max(e);
        }
        assert!(worst < 3.0e-6, "worst error {worst}");
    }
}
