//! Private experimental voice codec integration (feature `voice`).
//!
//! This only wires the Codec 2 3200 crate into the firmware image and
//! exercises one silent frame at boot so encode and decode are linked and
//! measurable (flash/RAM/stack). The M17 audio path is the next step; no task
//! uses the codec yet.

use ucodec2::Codec2_3200;

/// The codec state (about 11 KB of RAM: `Codec2_3200::STATE_BYTES`).  Kept in
/// BSS; initialised once at boot.
pub static mut CODEC: Codec2_3200 = Codec2_3200::zeroed();

/// Initialise the codec state and round-trip one silent 20 ms frame.  Called
/// once from `main` before the executors start, with the feature enabled.
pub fn boot() {
    // SAFETY: start-up is single-threaded here, before any executor or
    // interrupt can touch CODEC.
    unsafe {
        let codec = &mut *core::ptr::addr_of_mut!(CODEC);
        codec.init();
        let mut bits = [0u8; 8];
        codec.encode_into(&[0i16; 160], &mut bits);
        let mut pcm = [0i16; 160];
        codec.decode_into(&bits, &mut pcm);
        core::hint::black_box((bits, pcm));
    }
}
