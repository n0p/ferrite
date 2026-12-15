//! Private experimental M17 voice receive (feature `voice`).
//!
//! The M17 decoder's voice stream payloads come from the DSP task on [`RX`].
//! The thread-mode [`task`] decodes them with Codec 2 3200 (two 20 ms frames
//! per 16-byte payload, or one for `voice + data`) into the 8 kHz [`PCM`] ring;
//! the DSP task upsamples it 6x (linear interpolation) to DAC1 and drives the
//! audio route (PC12 low, PB8/PE4 amplifier, PE1 unmuted, PE9 speaker; restored
//! at EOS or when the squelch closes).  The codec state lives in BSS
//! ([`CODEC`], about 11 KB), initialised once at boot; the voice task is its
//! only user after start-up, so its ~10 KB codec stack never runs in interrupt
//! context or on the DSP task's stack.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex as M;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::channel::Channel;
use ferrite_core::voice::{decode_payload, Pcm, PAYLOAD_SAMPLES};
use ucodec2::Codec2_3200;

/// The codec state (about 11 KB of RAM: `Codec2_3200::STATE_BYTES`).  Kept in
/// BSS; initialised once at boot, then owned by the voice task.
pub static mut CODEC: Codec2_3200 = Codec2_3200::zeroed();

/// The 8 kHz PCM ring and route request (shared: voice task pushes, DSP fills).
static PCM: Mutex<M, RefCell<Pcm>> = Mutex::new(RefCell::new(Pcm::new()));

/// The DAC1-to-speaker route is up (the Radio task's `speaker()` leaves the amp alone meanwhile).
static ROUTE: AtomicBool = AtomicBool::new(false);

/// One M17 voice stream frame for the voice task.
#[derive(Clone, Copy)]
pub struct VoiceFrame {
    pub payload: [u8; 16],
    /// `DATA_TYPE_VOICE_DATA`: only the first 8 bytes are voice.
    pub voice_data: bool,
    pub end: bool,
}

/// M17 voice payloads waiting for the voice task: two deep (a frame is 40 ms).
pub static RX: Channel<M, VoiceFrame, 2> = Channel::new();

/// Initialise the codec state.  Called once from `main` before the executors
/// start, with the feature enabled.
pub fn boot() {
    // SAFETY: start-up is single-threaded here, before any executor or
    // interrupt can touch CODEC.
    unsafe {
        let codec = &mut *core::ptr::addr_of_mut!(CODEC);
        codec.init();
    }
}

/// Hand an M17 voice payload from the DSP decoder callback to the voice task.
pub fn send(payload: &[u8; 16], voice_data: bool, end: bool) {
    let _ = RX.try_send(VoiceFrame { payload: *payload, voice_data, end });
}

/// The route is needed by the DSP task now.
pub fn wanted() -> bool {
    PCM.lock(|p| p.borrow().route())
}

/// Enable/disable the PCM path (M17 decoder active and squelch open).
pub fn set_enabled(on: bool) {
    PCM.lock(|p| p.borrow_mut().set_enabled(on));
}

/// Drain up to `out.len()` 48 kHz samples from the PCM ring.
pub fn fill(out: &mut [i16]) -> usize {
    PCM.lock(|p| p.borrow_mut().fill(out))
}

/// Drop buffered audio and the route request now.
pub fn clear() {
    PCM.lock(|p| p.borrow_mut().stop());
}

/// Whether the hardware audio route is currently held for voice playback.
pub fn route_active() -> bool {
    ROUTE.load(Relaxed)
}

/// Put the RT-950 Pro's audio network on the voice receive route (`on`: DAC1
/// into the network, PC12 low; PB8 + PE4 amp on; PE1 unmuted; PE9 speaker) or
/// back on the BK4829s (PC12 high; the Radio task's next `speaker()` pass
/// restores the amp for whatever the receiver hears).
pub fn route_hw(on: bool) {
    ROUTE.store(on, Relaxed);
    if on {
        crate::hal::audio::MIC_INJECT.write(false);
        crate::board::AMP_EN[0].write(true);
        crate::board::AMP_EN[1].write(true);
        crate::board::ACC_ROUTE.write(false);
        crate::board::SPEAKER_BT.write(false);
    } else {
        crate::hal::audio::MIC_INJECT.write(true);
        crate::board::ACC_ROUTE.write(false);
        crate::board::SPEAKER_BT.write(false);
    }
}

/// Decode one frame into 8 kHz PCM and push it into the ring (in its own
/// frame: its buffers live on the voice task's stack, not in the task future).
#[inline(never)]
fn handle(f: &VoiceFrame) {
    let mut pcm = [0i16; PAYLOAD_SAMPLES];
    // SAFETY: called only by the voice task after boot's initialisation; CODEC
    // is its single owner from then on.
    let codec = unsafe { &mut *core::ptr::addr_of_mut!(CODEC) };
    let n = decode_payload(codec, &f.payload, f.voice_data, &mut pcm);
    PCM.lock(|p| {
        let mut p = p.borrow_mut();
        p.push(&pcm[..n]);
        if f.end {
            p.end();
        }
    });
}

/// The voice decode task (thread-mode executor): one M17 voice payload at a
/// time, decoded with Codec 2 3200 and pushed into the PCM ring.  Its ~10 KB
/// codec stack never runs in interrupt context, so it cannot nest on the UI
/// task's stack or slow the DSP task's capture and DAC halves.
#[embassy_executor::task]
pub async fn task() {
    loop {
        let f = RX.receive().await;
        handle(&f);
    }
}
