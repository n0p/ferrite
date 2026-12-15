//! Shared host-test helpers: deterministic AMBE 2450 frames and the untouched
//! mbelib oracle (tests/reference, compiled with ref_mbe_* symbols).

pub const BITS: usize = 49;

/// Build a 49-bit AMBE frame (unpacked 0/1 bytes, mbelib `ambe_d` order).
/// `b0` chooses w0/L (0..119 valid voice), `b1` the V/UV vector; the remaining
/// payload bits are a deterministic pattern covering the decoder paths.
pub fn make_frame(b0: u8, b1: u8, seed: u32) -> [u8; BITS] {
    let mut d = [0u8; BITS];
    let mut x = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    for bit in d.iter_mut() {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        *bit = ((x >> 16) & 1) as u8;
    }
    // b0 bits: ambe_d[0..4] (msb first) and ambe_d[37..40]
    for (j, bit) in d[..4].iter_mut().enumerate() {
        *bit = (b0 >> (3 - j)) & 1;
    }
    for (j, bit) in d[37..40].iter_mut().enumerate() {
        *bit = (b0 >> (2 - j)) & 1;
    }
    // b1 bits: ambe_d[4..8] << 4..1 and ambe_d[35] bit 0
    for (j, bit) in d[4..8].iter_mut().enumerate() {
        *bit = (b1 >> (4 - j)) & 1;
    }
    d[35] = b1 & 1;
    d
}

/// A sequence exercising voiced, unvoiced and voiced<->unvoiced transition
/// harmonies, low/high L, and the silence/erasure/tone special frames.
pub fn frames() -> Vec<[u8; BITS]> {
    let mut v = Vec::new();
    // Normal voice frames across the L range (b0 0 -> L=9, b0 119 -> L=56),
    // with different V/UV vectors (b1 0..31).
    for i in 0..24u8 {
        let b0 = match i % 6 {
            0 => 0,
            1 => 12,
            2 => 40,
            3 => 70,
            4 => 100,
            _ => 119,
        };
        let b1 = i % 32;
        v.push(make_frame(b0, b1, 0x1234_0000 + i as u32));
    }
    // More vuv vectors at a mid pitch.
    for i in 0..32u8 {
        v.push(make_frame(60, i, 0xabcd_0000 + i as u32));
    }
    // Silence (b0=124/125), erasure (120..123) and tone (126/127).
    for b0 in [120u8, 123, 124, 125, 126, 127] {
        v.push(make_frame(b0, 0, 0x5555_0000 + b0 as u32));
    }
    v
}

/// Opaque reference state, allocated aligned (Vec<u32>) and sized by C.
pub struct Ref {
    mem: Vec<u32>,
}

impl Ref {
    pub fn new() -> Self {
        let size = unsafe { ref_state_size() } as usize;
        let words = size.div_ceil(4);
        let mut mem = vec![0u32; words];
        unsafe { ref_init(mem.as_mut_ptr() as *mut u8) };
        Ref { mem }
    }

    pub fn decode(&mut self, ambe: &[u8; BITS], pcm: &mut [i16; 160], uvq: i32) {
        unsafe {
            ref_decode(
                self.mem.as_mut_ptr() as *mut u8,
                ambe.as_ptr(),
                pcm.as_mut_ptr(),
                uvq,
            );
        }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        // no-op; keeps Ref non-Copy
    }
}

extern "C" {
    fn ref_state_size() -> u32;
    fn ref_init(state: *mut u8);
    fn ref_decode(state: *mut u8, ambe: *const u8, pcm: *mut i16, uvq: i32);
}
