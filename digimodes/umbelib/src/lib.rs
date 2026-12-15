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

// C libm ABI shims for the bare-metal target: the firmware has no C libm, so
// these call the pure-Rust `libm` crate.  The C sources are compiled with
// `cosf`/`sinf`/... renamed to these umbelib_* names (build.rs), keeping them
// distinct from ucodec2's sinf/cosf/... shims in the same firmware.  Host
// builds link the system libm instead, so the reference comparison is exact.
#[cfg(target_os = "none")]
mod c_math {
    #[no_mangle]
    pub extern "C" fn umbelib_cosf(x: f32) -> f32 {
        libm::cosf(x)
    }
    #[no_mangle]
    pub extern "C" fn umbelib_sinf(x: f32) -> f32 {
        libm::sinf(x)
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
