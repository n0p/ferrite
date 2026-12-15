//! # ucodec2
//!
//! Codec 2 at 3200 bit/s for Ferrite's private experimental voice branch.
//! `no_std`, no allocator: the state lives in a caller-provided static/arena,
//! all FFT twiddles are `const` in flash, the forward/inverse 512-point real
//! FFT share one temporary buffer, and the peak stack of encode/decode is
//! bounded by the C code (~8-9 KB, see README).
//!
//! The C sources are a trimmed Codec 2 1.2.0 (LGPL-2.1) in
//! `third_party/codec2/`.  **Private use only; do not distribute** (see
//! README.md).
//!
//! ```
//! use ucodec2::Codec2_3200;
//! let mut codec = Codec2_3200::new();
//! let bits = codec.encode(&[0i16; 160]);
//! let pcm = codec.decode(&bits);
//! assert_eq!(pcm.len(), 160);
//! ```

#![no_std]
#![allow(non_camel_case_types)]

mod ffi {
    extern "C" {
        pub fn ucodec2_init(state: *mut u8);
        pub fn ucodec2_encode(state: *mut u8, bits: *mut u8, speech: *const i16);
        pub fn ucodec2_decode(state: *mut u8, bits: *const u8, speech: *mut i16);
        pub fn ucodec2_state_size() -> u32;
    }
}

include!(concat!(env!("OUT_DIR"), "/state_size.rs"));

/// Number of C ABI samples per frame (20 ms at 8 kHz).
pub const SAMPLES_PER_FRAME: usize = 160;
/// Bytes (64 bits) per 3200 bit/s frame.
pub const BYTES_PER_FRAME: usize = 8;

/// Codec 2 3200 codec state.  Place it in a `static` (or an arena): the whole
/// state is `STATE_BYTES` bytes of RAM, no heap.  Call [`init`](Self::init) or
/// use [`new`](Self::new) before encode/decode.
#[repr(C, align(8))]
pub struct Codec2_3200 {
    state: [u8; STATE_BYTES],
}

impl Codec2_3200 {
    /// Size of the C codec state in bytes (what the caller pays in RAM).
    pub const STATE_BYTES: usize = STATE_BYTES;

    /// A zeroed, uninitialised codec, usable in a `const`/`static` item.
    /// Call [`init`](Self::init) once before use.
    pub const fn zeroed() -> Self {
        Self {
            state: [0; STATE_BYTES],
        }
    }

    /// Initialise the codec state.  Cheap enough to run at power-on (no FFT
    /// twiddle generation: the tables are in flash).
    pub fn init(&mut self) {
        // SAFETY: `state` is STATE_BYTES (the target's sizeof(struct CODEC2)),
        // aligned to 8 and exclusively borrowed for the call.
        unsafe { ffi::ucodec2_init(self.state.as_mut_ptr()) }
    }

    /// A fresh, initialised codec.
    pub fn new() -> Self {
        let mut c = Self::zeroed();
        c.init();
        c
    }

    /// Encode 160 16-bit PCM samples (20 ms at 8 kHz) to 8 bytes (64 bits).
    pub fn encode(&mut self, pcm: &[i16; SAMPLES_PER_FRAME]) -> [u8; BYTES_PER_FRAME] {
        let mut bits = [0u8; BYTES_PER_FRAME];
        self.encode_into(pcm, &mut bits);
        bits
    }

    /// Decode 8 bytes (64 bits) to 160 16-bit PCM samples.
    pub fn decode(&mut self, bits: &[u8; BYTES_PER_FRAME]) -> [i16; SAMPLES_PER_FRAME] {
        let mut pcm = [0i16; SAMPLES_PER_FRAME];
        self.decode_into(bits, &mut pcm);
        pcm
    }

    /// Encode into a caller-provided buffer (avoids the 8-byte return copy).
    pub fn encode_into(
        &mut self,
        pcm: &[i16; SAMPLES_PER_FRAME],
        bits: &mut [u8; BYTES_PER_FRAME],
    ) {
        // SAFETY: state is initialised and exclusively borrowed; pcm/bits are
        // 160 and 8 elements as the C API requires.
        unsafe {
            ffi::ucodec2_encode(self.state.as_mut_ptr(), bits.as_mut_ptr(), pcm.as_ptr());
        }
    }

    /// Decode into a caller-provided buffer (avoids the 320-byte return copy).
    pub fn decode_into(
        &mut self,
        bits: &[u8; BYTES_PER_FRAME],
        pcm: &mut [i16; SAMPLES_PER_FRAME],
    ) {
        // SAFETY: state is initialised and exclusively borrowed; pcm/bits are
        // 160 and 8 elements as the C API requires.
        unsafe {
            ffi::ucodec2_decode(self.state.as_mut_ptr(), bits.as_ptr(), pcm.as_mut_ptr());
        }
    }

    /// Size reported by the C side for the state actually compiled.
    pub fn c_state_size() -> usize {
        // SAFETY: pure getter, no arguments.
        unsafe { ffi::ucodec2_state_size() as usize }
    }
}

impl Default for Codec2_3200 {
    fn default() -> Self {
        Self::new()
    }
}

// C libm ABI shims for the bare-metal target: the firmware has no C libm, so
// these call the pure-Rust `libm` crate.  Host builds link the system libm
// (so the decode test vector matches the stock host codec2 exactly).
#[cfg(target_os = "none")]
mod c_math {
    #[no_mangle]
    pub extern "C" fn sinf(x: f32) -> f32 {
        libm::sinf(x)
    }
    #[no_mangle]
    pub extern "C" fn cosf(x: f32) -> f32 {
        libm::cosf(x)
    }
    #[no_mangle]
    pub extern "C" fn atan2f(y: f32, x: f32) -> f32 {
        libm::atan2f(y, x)
    }
    #[no_mangle]
    pub extern "C" fn acosf(x: f32) -> f32 {
        libm::acosf(x)
    }
    #[no_mangle]
    pub extern "C" fn sqrtf(x: f32) -> f32 {
        libm::sqrtf(x)
    }
    #[no_mangle]
    pub extern "C" fn floorf(x: f32) -> f32 {
        libm::floorf(x)
    }
    #[no_mangle]
    pub extern "C" fn ceilf(x: f32) -> f32 {
        libm::ceilf(x)
    }
    #[no_mangle]
    pub extern "C" fn fabsf(x: f32) -> f32 {
        libm::fabsf(x)
    }
    #[no_mangle]
    pub extern "C" fn roundf(x: f32) -> f32 {
        libm::roundf(x)
    }
    #[no_mangle]
    pub extern "C" fn powf(x: f32, y: f32) -> f32 {
        libm::powf(x, y)
    }
    #[no_mangle]
    pub extern "C" fn log10f(x: f32) -> f32 {
        libm::log10f(x)
    }
    #[no_mangle]
    pub extern "C" fn logf(x: f32) -> f32 {
        libm::logf(x)
    }
    #[no_mangle]
    pub extern "C" fn expf(x: f32) -> f32 {
        libm::expf(x)
    }
}
