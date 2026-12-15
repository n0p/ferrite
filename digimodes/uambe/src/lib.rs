//! # uambe
//!
//! Fixed-point AMBE+2 (DMR 3600x2450) encoder for Ferrite's private
//! experimental voice branch: `no_std` and allocation-free, with the caller
//! owning the encoder state.  One call consumes 160 16-bit PCM samples
//! (20 ms at 8 kHz) and, once the one-frame look-ahead is filled, produces
//! 9 bytes: the 72 channel bits of a DMR AMBE+2 frame (FEC included, MSB
//! first), exactly what [`udmr::ambe::decode_frame`](../udmr/ambe/index.html)
//! takes apart for `umbelib::Ambe2450::decode`.
//!
//! The C sources are the unmodified fixed-point encoder from
//! `va3bpf/dmr-vocoder` (BSD-3 clause 4: no commercial use; see
//! `third_party/ambe/LICENSE` and `CREDITS`).  Private experimental use only.
//!
//! ```
//! use uambe::AmbeEnc;
//! let mut enc = AmbeEnc::new();
//! let pcm = [0i16; 160];
//! let mut frame = [0u8; 9];
//! // First call only fills the look-ahead and returns false.
//! assert!(!enc.encode(&pcm, &mut frame));
//! // Push one frame of zeros to flush the encoder's delay.
//! assert!(enc.encode(&pcm, &mut frame));
//! ```

#![no_std]
#![allow(non_camel_case_types)]

mod ffi {
    extern "C" {
        pub fn uambe_init(e: *mut u8);
        pub fn uambe_encode(e: *mut u8, input: *const i16, out9: *mut u8) -> i32;
        pub fn uambe_state_size() -> u32;
    }
}

include!(concat!(env!("OUT_DIR"), "/state_size.rs"));

/// Number of 16-bit PCM samples per 20 ms frame (8 kHz).
pub const SAMPLES_PER_FRAME: usize = 160;
/// Bytes per encoded DMR AMBE+2 frame (72 channel bits, MSB first).
pub const FRAME_BYTES: usize = 9;
/// One-frame look-ahead: push this many zero frames after the last input to
/// obtain the final encoded frames (`AMBE_ENC_DELAY` in the C API).
pub const DELAY_FRAMES: usize = 1;

/// AMBE+2 encoder state: the caller pays `STATE_BYTES` bytes of RAM, no heap.
/// Place it in a `static` (or an arena) and call [`init`](Self::init) once, or
/// use [`new`](Self::new).  The C encoder also keeps its work scratch and a few
/// per-call buffers as private statics (~11 KB of `.bss`): the encoder is not
/// reentrant, so only one encode sequence runs at a time.
#[repr(C, align(8))]
pub struct AmbeEnc {
    state: [u8; STATE_BYTES],
}

impl AmbeEnc {
    /// Size of the C encoder state in bytes (what the caller pays in RAM).
    pub const STATE_BYTES: usize = STATE_BYTES;

    /// A zeroed, uninitialised encoder, usable in a `const`/`static` item.
    /// Call [`init`](Self::init) once before use.
    pub const fn zeroed() -> Self {
        Self {
            state: [0; STATE_BYTES],
        }
    }

    /// Initialise the encoder state (deterministic: no clocks or RNG).
    pub fn init(&mut self) {
        // SAFETY: `state` is STATE_BYTES (the target's sizeof(ambe_encoder)),
        // aligned to 8 and exclusively borrowed for the call.
        unsafe { ffi::uambe_init(self.state.as_mut_ptr()) }
    }

    /// A fresh, initialised encoder.
    pub fn new() -> Self {
        let mut e = Self::zeroed();
        e.init();
        e
    }

    /// Encode one 160-sample PCM frame.  Returns `true` once the look-ahead is
    /// full and `out` holds the encoded 9-byte DMR AMBE+2 frame (the first
    /// call returns `false` and leaves `out` untouched; push [`DELAY_FRAMES`]
    /// zero frames at the end to flush the final frame).
    pub fn encode(&mut self, pcm: &[i16; SAMPLES_PER_FRAME], out: &mut [u8; FRAME_BYTES]) -> bool {
        // SAFETY: state is initialised and exclusively borrowed; pcm and out
        // are 160 and 9 elements as the C API requires.
        let rc = unsafe {
            ffi::uambe_encode(self.state.as_mut_ptr(), pcm.as_ptr(), out.as_mut_ptr())
        };
        rc != 0
    }

    /// Size reported by the C side for the state actually compiled.
    pub fn c_state_size() -> usize {
        // SAFETY: pure getter, no arguments.
        unsafe { ffi::uambe_state_size() as usize }
    }
}

impl Default for AmbeEnc {
    fn default() -> Self {
        Self::new()
    }
}
