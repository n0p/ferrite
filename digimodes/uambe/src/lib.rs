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
//! The C sources are the fixed-point encoder from `va3bpf/dmr-vocoder`
//! (BSD-3 clause 4: no commercial use; see `third_party/ambe/LICENSE` and
//! `CREDITS`), minimally adapted so the work scratch is caller-owned
//! (`ambe_work` / [`AmbeScratch`]) and the encoder is reentrant.
//! Private experimental use only.
//!
//! ```
//! use uambe::{AmbeEnc, AmbeScratch};
//! let mut enc = AmbeEnc::new();
//! let mut scratch = AmbeScratch::new();
//! let pcm = [0i16; 160];
//! let mut frame = [0u8; 9];
//! // First call only fills the look-ahead and returns false.
//! assert!(!enc.encode_with_scratch(&mut scratch, &pcm, &mut frame));
//! // Push one frame of zeros to flush the encoder's delay.
//! assert!(enc.encode_with_scratch(&mut scratch, &pcm, &mut frame));
//! ```

#![no_std]
#![allow(non_camel_case_types)]

mod ffi {
    extern "C" {
        pub fn uambe_init(e: *mut u8);
        pub fn uambe_encode(e: *mut u8, w: *mut u8, input: *const i16, out9: *mut u8) -> i32;
        pub fn uambe_state_size() -> u32;
        pub fn uambe_work_size() -> u32;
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
/// use [`new`](Self::new).  The C encoder keeps no mutable file-scope state:
/// its work scratch (10,968 bytes: FFT/E(P)/tracker/quantizer area, cumulative
/// spectrum, harmonic fit, spectrum parts and the rate flag) lives in the
/// caller's [`AmbeScratch`], so one encoder and scratch are reentrant.
#[repr(C, align(8))]
pub struct AmbeEnc {
    state: [u8; STATE_BYTES],
}

/// Caller-owned work scratch for the AMBE+2 encoder: `BYTES` bytes (10,968 on
/// both host x86-64 and the thumbv7em target, no pointers in the struct).
/// One per encoder in use; it may be zeroed once and reused across frames or
/// encode sequences.  Pass it to [`AmbeEnc::encode_with_scratch`].
#[repr(C, align(8))]
pub struct AmbeScratch {
    work: [u8; WORK_BYTES],
}

impl AmbeScratch {
    /// Size of the C work scratch in bytes (10,968).
    pub const BYTES: usize = WORK_BYTES;

    /// A zeroed scratch, usable in a `const`/`static` item.
    pub const fn zeroed() -> Self {
        Self { work: [0; WORK_BYTES] }
    }

    /// A fresh zeroed scratch.
    pub fn new() -> Self {
        Self::zeroed()
    }

    /// Size reported by the C side for the work scratch actually compiled.
    pub fn c_scratch_size() -> usize {
        // SAFETY: pure getter, no arguments.
        unsafe { ffi::uambe_work_size() as usize }
    }
}

impl Default for AmbeScratch {
    fn default() -> Self {
        Self::new()
    }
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

    /// Encode one 160-sample PCM frame using the caller's `scratch`.  Returns
    /// `true` once the look-ahead is full and `out` holds the encoded 9-byte
    /// DMR AMBE+2 frame (the first call returns `false` and leaves `out`
    /// untouched; push [`DELAY_FRAMES`] zero frames at the end to flush the
    /// final frame).  Only this encoder and `scratch` are touched: two
    /// encoders with their own scratch are independent (reentrant).
    pub fn encode_with_scratch(
        &mut self,
        scratch: &mut AmbeScratch,
        pcm: &[i16; SAMPLES_PER_FRAME],
        out: &mut [u8; FRAME_BYTES],
    ) -> bool {
        // SAFETY: state is initialised and exclusively borrowed; scratch is
        // WORK_BYTES aligned to 8 and exclusively borrowed; pcm and out are
        // 160 and 9 elements as the C API requires.
        let rc = unsafe {
            ffi::uambe_encode(
                self.state.as_mut_ptr(),
                scratch.work.as_mut_ptr(),
                pcm.as_ptr(),
                out.as_mut_ptr(),
            )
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
