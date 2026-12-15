//! Shared host-test helpers: deterministic PCM signals, fixed/reference
//! encoder wrappers and the AMBE field unpacking used by the equivalence test.
#![allow(dead_code)]

use std::sync::Mutex;
use uambe::{AmbeEnc, AmbeScratch, FRAME_BYTES, SAMPLES_PER_FRAME};

/// The double-precision reference oracle keeps its own C statics, so tests
/// in one binary must not call it from two threads at once.
pub static LOCK: Mutex<()> = Mutex::new(());

/// Generate a deterministic PCM signal of `frames` 20 ms frames.
pub fn signal(name: &str, frames: usize) -> Vec<[i16; SAMPLES_PER_FRAME]> {
    let mut out = Vec::with_capacity(frames);
    let mut rng = 0x2545_F491u32;
    for k in 0..frames {
        let mut pcm = [0i16; SAMPLES_PER_FRAME];
        for (i, s) in pcm.iter_mut().enumerate() {
            let n = (k * SAMPLES_PER_FRAME + i) as f64;
            let v = match name {
                "sine" => (12000.0 * (2.0 * std::f64::consts::PI * 440.0 * n / 8000.0).sin()).round(),
                "noise" => {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    ((rng >> 16) as i32 % 24001 - 12000) as f64
                }
                "complex" => {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let jitter = ((rng >> 16) as i32 % 1001 - 500) as f64;
                    (5000.0 * (2.0 * std::f64::consts::PI * (200.0 + k as f64 * 20.0) * n / 8000.0).sin()
                        + 2500.0 * (2.0 * std::f64::consts::PI * 1300.0 * n / 8000.0).sin()
                        + jitter)
                        .round()
                }
                "silence" => 0.0,
                _ => panic!("unknown signal {name}"),
            };
            *s = v.clamp(-32768.0, 32767.0) as i16;
        }
        out.push(pcm);
    }
    out
}

/// Encode a whole signal, pushing one zero frame at the end to flush the
/// encoder's one-frame look-ahead.  Returns one 9-byte frame per input frame.
pub fn encode_all(
    enc: &mut AmbeEnc,
    scratch: &mut AmbeScratch,
    pcm: &[[i16; SAMPLES_PER_FRAME]],
) -> Vec<[u8; FRAME_BYTES]> {
    let mut out = Vec::with_capacity(pcm.len());
    let mut frame = [0u8; FRAME_BYTES];
    for (i, block) in pcm.iter().enumerate() {
        let got = enc.encode_with_scratch(scratch, block, &mut frame);
        if i == 0 {
            assert!(!got, "the first call only fills the look-ahead");
        }
        if got {
            out.push(frame);
        }
    }
    let zeros = [0i16; SAMPLES_PER_FRAME];
    assert!(
        enc.encode_with_scratch(scratch, &zeros, &mut frame),
        "flush frame must be produced"
    );
    out.push(frame);
    assert_eq!(out.len(), pcm.len());
    out
}

/// Build the 9 AMBE parameter indices `b0..b8` from a 49-bit frame
/// (`udmr::ambe::decode_frame` order, one bit per byte), matching the C
/// `ambe_unpack_b`.
pub fn unpack_b(d: &[u8; 49]) -> [u8; 9] {
    const B_LEN: [usize; 9] = [7, 5, 5, 9, 7, 5, 4, 4, 3];
    const B_BITS: [[usize; 9]; 9] = [
        [0, 1, 2, 3, 37, 38, 39, 0, 0],
        [4, 5, 6, 7, 35, 0, 0, 0, 0],
        [8, 9, 10, 11, 36, 0, 0, 0, 0],
        [12, 13, 14, 15, 16, 17, 18, 19, 43],
        [20, 21, 22, 23, 40, 41, 42, 0, 0],
        [24, 25, 26, 27, 44, 0, 0, 0, 0],
        [28, 29, 30, 45, 0, 0, 0, 0, 0],
        [31, 32, 33, 46, 0, 0, 0, 0, 0],
        [34, 47, 48, 0, 0, 0, 0, 0, 0],
    ];
    let mut b = [0u8; 9];
    for (f, out) in b.iter_mut().enumerate() {
        let mut v = 0u8;
        for &idx in B_BITS[f].iter().take(B_LEN[f]) {
            v = (v << 1) | (d[idx] & 1);
        }
        *out = v;
    }
    b
}

/// Opaque double-precision reference encoder state (tests/reference, symbols
/// renamed ref_* by build.rs), 8-byte aligned like the C struct.
pub struct RefEnc {
    mem: Vec<u64>,
}

impl RefEnc {
    pub fn new() -> Self {
        let size = unsafe { ref_ambe_state_size() } as usize;
        let mut mem = vec![0u64; size.div_ceil(8)];
        unsafe { ref_ambe_init(mem.as_mut_ptr() as *mut u8) };
        RefEnc { mem }
    }

    pub fn encode(&mut self, pcm: &[i16; SAMPLES_PER_FRAME], out: &mut [u8; FRAME_BYTES]) -> bool {
        // SAFETY: mem is at least sizeof(ambe_encoder) bytes, aligned to 8,
        // and pcm/out have the C API's sizes.
        let rc = unsafe {
            ref_ambe_frame(self.mem.as_mut_ptr() as *mut u8, pcm.as_ptr(), out.as_mut_ptr())
        };
        rc != 0
    }
}

impl Drop for RefEnc {
    fn drop(&mut self) {
        // no-op; keeps RefEnc non-Copy
    }
}

extern "C" {
    fn ref_ambe_state_size() -> u32;
    fn ref_ambe_init(e: *mut u8);
    fn ref_ambe_frame(e: *mut u8, input: *const i16, out9: *mut u8) -> i32;
}
