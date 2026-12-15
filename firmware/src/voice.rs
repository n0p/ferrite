//! Private experimental M17 voice (feature `voice`).
//!
//! **Receive.** The M17 decoder's voice stream payloads come from the DSP task
//! on [`RX`].  The thread-mode [`task`] decodes them with Codec 2 3200 (two
//! 20 ms frames per 16-byte payload, or one for `voice + data`) into the 8 kHz
//! [`PCM`] ring; the DSP task upsamples it 6x (linear interpolation) to DAC1 and
//! drives the audio route (PC12 low, PB8/PE4 amplifier, PE1 unmuted, PE9
//! speaker; restored at EOS or when the squelch closes).  The codec state lives
//! in BSS ([`CODEC`], about 11 KB), initialised once at boot; the voice task is
//! its only user after start-up, so its ~10 KB codec stack never runs in
//! interrupt context or on the DSP task's stack.
//!
//! **Transmit.** The microphone path is the idle BK4829's microphone codec
//! (the chip that is not transmitting): `REG_30 = 0x0306` (TX DSP, AF DAC and
//! mic ADC on, no PLL/PA), its microphone gain full (`REG_7D[5:0] = 0x3F`) and
//! its AF output routed onto the shared audio net (`REG_47` normal), with PB8
//! low (microphone on its line).  PA2 (ADC1 channel 2) samples that net at
//! 48 kHz; the DSP task's [`ferrite_core::voice::MicDecim`] low-passes and
//! decimates it 6:1 to 8 kHz into the same [`PCM`] ring (in microphone mode,
//! half-duplex with RX) and wakes [`task`].  Every 320 samples (40 ms) the
//! voice task encodes two Codec 2 3200 frames into one 16-byte stream payload,
//! builds the M17 stream frame (LICH from the LSF, frame number, EOS on the
//! final frame) with [`ferrite_core::voice::encode_voice_payload`] and queues
//! the 46-byte payload in [`TXQ`].  The DSP task feeds them into
//! [`ferrite_core::digitx::M17VoiceGen`], which modulates preamble, LSF, stream
//! frames and EoT with `u4fsk` on DAC1 through `play_start()` (PC12 high, the
//! existing data TX path).  On PTT release [`tx_end`] asks the voice task for
//! the EOS frame; the Radio task waits for `DIGI_DONE` before unkeying.
//!
//! Hardware note (to confirm on the bench): the microphone line and the audio
//! net are shared.  OpenRTX captures the microphone through the idle BK4829
//! with PC12 low and transmits M17 from the keyed chip's tone generator;
//! Ferrite's data TX injects DAC1 with PC12 high (and isolates the microphone
//! with PB8 high).  This implementation configures the idle chip's microphone
//! codec for PA2 capture and uses `play_start()` (PC12 high) for the DAC1
//! 4FSK, so DAC1 and the idle chip's microphone ADC share the line: the bench
//! must verify whether the idle chip hears the injected baseband too, and if
//! so the transmit source must move to the tone-generator route or the line
//! must be split.  The capture path up to [`PCM`] is independent of that
//! choice.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use embassy_futures::select::{select, Either};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex as M;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::channel::Channel;
#[cfg(feature = "tx")]
use embassy_sync::signal::Signal;
use ferrite_core::voice::{decode_payload, Pcm, PAYLOAD_SAMPLES};
use ucodec2::Codec2_3200;

/// AMBE 2450 decoder state size for the DMR RX path (umbelib, ISC), wired by
/// the `voice` feature.  Built now so the crate is compiled for the radio
/// target; the state is not yet placed in BSS and no DMR RX path calls it.
#[allow(dead_code)]
const AMBE2450_STATE_BYTES: usize = umbelib::Ambe2450::STATE_BYTES;

/// The codec state (about 11 KB of RAM: `Codec2_3200::STATE_BYTES`).  Kept in
/// BSS; initialised once at boot, then owned by the voice task.
pub static mut CODEC: Codec2_3200 = Codec2_3200::zeroed();

/// The 8 kHz PCM ring and route request (shared: voice task pushes/reads, DSP fills/pushes).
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

/// Wakes the voice task for transmit work (microphone samples, EOS, abort).
#[cfg(feature = "tx")]
static TX_WAKE: Signal<M, ()> = Signal::new();

/// Encoded M17 stream payloads waiting for the DSP task's generator: three
/// frames (120 ms) of 46-byte payloads and their EOS flag.
#[cfg(feature = "tx")]
const TXQ_LEN: usize = 3;
#[cfg(feature = "tx")]
struct TxQueue {
    frames: [[u8; ferrite_core::voice::M17_PAYLOAD_BYTES]; TXQ_LEN],
    ends: [bool; TXQ_LEN],
    head: u8,
    len: u8,
}

#[cfg(feature = "tx")]
static TXQ: Mutex<M, RefCell<TxQueue>> = Mutex::new(RefCell::new(TxQueue {
    frames: [[0; ferrite_core::voice::M17_PAYLOAD_BYTES]; TXQ_LEN],
    ends: [false; TXQ_LEN],
    head: 0,
    len: 0,
}));

#[cfg(feature = "tx")]
struct TxState {
    lsf: [u8; ferrite_core::voice::M17_LSF_BYTES],
    number: u16,
    active: bool,
    end_sent: bool,
}

#[cfg(feature = "tx")]
static TX_STATE: Mutex<M, RefCell<TxState>> = Mutex::new(RefCell::new(TxState {
    lsf: [0; ferrite_core::voice::M17_LSF_BYTES],
    number: 0,
    active: false,
    end_sent: false,
}));

#[cfg(feature = "tx")]
static TX_END: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "tx")]
static TX_ABORT: AtomicBool = AtomicBool::new(false);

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

/// Begin M17 voice TX from `src` to `dst`: stores the LSF (for the LICH),
/// resets the frame numbering and queues, and puts the PCM ring in microphone
/// capture mode.  False for an invalid (zero) address.
#[cfg(feature = "tx")]
pub fn tx_begin(src: &[u8; 6], dst: &[u8; 6]) -> bool {
    let Some(lsf) = ferrite_core::voice::voice_lsf_bytes(src, dst) else {
        return false;
    };
    TX_END.store(false, Relaxed);
    TX_ABORT.store(false, Relaxed);
    TX_STATE.lock(|s| {
        let mut s = s.borrow_mut();
        s.lsf = lsf;
        s.number = 0;
        s.active = true;
        s.end_sent = false;
    });
    TXQ.lock(|q| {
        let mut q = q.borrow_mut();
        q.head = 0;
        q.len = 0;
    });
    PCM.lock(|p| p.borrow_mut().start_mic());
    TX_WAKE.signal(());
    true
}

/// Ask the voice task to finish the stream with an EOS frame.
#[cfg(feature = "tx")]
pub fn tx_end() {
    TX_END.store(true, Relaxed);
    TX_WAKE.signal(());
}

/// Abort the voice transmission at once (cut, timeout, safe state).
#[cfg(feature = "tx")]
pub fn tx_abort() {
    TX_ABORT.store(true, Relaxed);
    TX_WAKE.signal(());
}

/// The DSP task's microphone samples at 8 kHz (64 per 8 ms ADC half) into the
/// PCM ring; wakes the voice task when a full 40 ms frame (320 samples) is in.
#[cfg(feature = "tx")]
pub fn mic_push(samples: &[i16]) {
    let ready = PCM.lock(|p| {
        let mut p = p.borrow_mut();
        p.push_mic(samples);
        p.mic_len() >= PAYLOAD_SAMPLES
    });
    if ready {
        TX_WAKE.signal(());
    }
}

/// Feed the DSP generator from the encoded queue while it has ring space.
#[cfg(feature = "tx")]
pub fn feed_gen(g: &mut ferrite_core::digitx::M17VoiceGen) {
    TXQ.lock(|q| {
        let mut q = q.borrow_mut();
        while g.wants_frame() && q.len > 0 {
            let at = q.head as usize;
            let frame = q.frames[at];
            let end = q.ends[at];
            if !g.push_payload(&frame, end) {
                break;
            }
            q.head = ((at + 1) % TXQ_LEN) as u8;
            q.len -= 1;
        }
    });
}

#[cfg(feature = "tx")]
fn txq_push(payload: &[u8; ferrite_core::voice::M17_PAYLOAD_BYTES], end: bool) -> bool {
    TXQ.lock(|q| {
        let mut q = q.borrow_mut();
        if q.len as usize >= TXQ_LEN {
            return false;
        }
        let at = (q.head as usize + q.len as usize) % TXQ_LEN;
        q.frames[at] = *payload;
        q.ends[at] = end;
        q.len += 1;
        true
    })
}

#[cfg(feature = "tx")]
fn tx_running() -> bool {
    TX_STATE.lock(|s| s.borrow().active)
}

#[cfg(feature = "tx")]
fn tx_state_number() -> u16 {
    TX_STATE.lock(|s| s.borrow().number)
}

#[cfg(feature = "tx")]
fn tx_commit(end: bool) {
    TX_STATE.lock(|s| {
        let mut s = s.borrow_mut();
        s.number = (s.number + 1) & 0x7FFF;
        if end {
            s.end_sent = true;
            s.active = false;
        }
    });
    if end {
        PCM.lock(|p| p.borrow_mut().stop_mic());
    }
}

/// Encode one 40 ms payload (or the padded final one) on the voice task's
/// stack: pops 320 microphone samples (or what remains, zero padded when `end`),
/// encodes with Codec 2 3200 and builds the M17 stream frame payload for the
/// current frame number.  Out of line so the codec's 8 KB encode stack stays in
/// its own frame, off the task future.
#[cfg(feature = "tx")]
#[inline(never)]
fn tx_encode_one(codec_tx: &mut bool, end: bool) -> Option<[u8; ferrite_core::voice::M17_PAYLOAD_BYTES]> {
    let mut pcm = [0i16; PAYLOAD_SAMPLES];
    let n = PCM.lock(|p| p.borrow_mut().pop_mic(&mut pcm));
    if !end && n < PAYLOAD_SAMPLES {
        return None;
    }
    // SAFETY: only the voice task uses CODEC after boot's initialisation.
    let codec = unsafe { &mut *core::ptr::addr_of_mut!(CODEC) };
    if !*codec_tx {
        codec.init();
        *codec_tx = true;
    }
    let voice = ferrite_core::voice::encode_voice_samples(codec, &pcm);
    let lsf = TX_STATE.lock(|s| s.borrow().lsf);
    let number = tx_state_number();
    ferrite_core::voice::encode_voice_payload(&lsf, number, end, &voice)
}

/// The voice task's transmit pump (feature `tx`): encodes available 40 ms
/// frames and pushes them to the generator's queue; on PTT release pads and
/// sends the EOS frame.  Runs on the thread-mode task, never in an interrupt.
#[cfg(feature = "tx")]
async fn tx_pump(codec_tx: &mut bool) {
    loop {
        if TX_ABORT.load(Relaxed) {
            TX_STATE.lock(|s| {
                let mut s = s.borrow_mut();
                s.active = false;
                s.end_sent = false;
            });
            PCM.lock(|p| p.borrow_mut().stop_mic());
            return;
        }
        let avail = PCM.lock(|p| p.borrow().mic_len());
        let end = TX_END.load(Relaxed);
        let end_sent = TX_STATE.lock(|s| s.borrow().end_sent);
        if avail >= PAYLOAD_SAMPLES {
            let Some(payload) = tx_encode_one(codec_tx, false) else { return };
            wait_queue_space(payload, false, codec_tx).await;
        } else if end && !end_sent {
            let Some(payload) = tx_encode_one(codec_tx, true) else { return };
            wait_queue_space(payload, true, codec_tx).await;
            return;
        } else {
            return;
        }
    }
}

#[cfg(feature = "tx")]
async fn wait_queue_space(
    payload: [u8; ferrite_core::voice::M17_PAYLOAD_BYTES],
    end: bool,
    _codec_tx: &mut bool,
) {
    loop {
        if TX_ABORT.load(Relaxed) {
            TX_STATE.lock(|s| {
                let mut s = s.borrow_mut();
                s.active = false;
                s.end_sent = false;
            });
            PCM.lock(|p| p.borrow_mut().stop_mic());
            return;
        }
        if txq_push(&payload, end) {
            tx_commit(end);
            return;
        }
        embassy_time::Timer::after_millis(2).await;
    }
}

/// Decode one frame into 8 kHz PCM and push it into the ring (in its own
/// frame: its buffers live on the voice task's stack, not in the task future).
#[inline(never)]
fn handle(f: &VoiceFrame, codec_tx: &mut bool) {
    let mut pcm = [0i16; PAYLOAD_SAMPLES];
    // SAFETY: called only by the voice task after boot's initialisation; CODEC
    // is its single owner from then on.
    let codec = unsafe { &mut *core::ptr::addr_of_mut!(CODEC) };
    if *codec_tx {
        codec.init(); // TX left the codec in encoder state: re-prime for decode
        *codec_tx = false;
    }
    let n = decode_payload(codec, &f.payload, f.voice_data, &mut pcm);
    PCM.lock(|p| {
        let mut p = p.borrow_mut();
        p.push(&pcm[..n]);
        if f.end {
            p.end();
        }
    });
}

/// The voice task (thread-mode executor): M17 voice payloads decoded with
/// Codec 2 3200 into the PCM ring, and with `tx` the microphone frames encoded
/// and queued for the M17 voice generator.  Its ~10 KB codec stack never runs in
/// interrupt context, so it cannot nest on the UI task's stack or slow the DSP
/// task's capture and DAC halves.
#[embassy_executor::task]
pub async fn task() {
    let mut codec_tx = false;
    loop {
        #[cfg(feature = "tx")]
        if tx_running() {
            tx_pump(&mut codec_tx).await;
        }
        #[cfg(feature = "tx")]
        let wake = TX_WAKE.wait();
        #[cfg(not(feature = "tx"))]
        let wake = core::future::pending::<()>();
        match select(RX.receive(), wake).await {
            Either::First(f) => {
                #[cfg(feature = "tx")]
                if tx_running() {
                    continue; // stale RX frame while transmitting: the codec is encoding
                }
                handle(&f, &mut codec_tx);
            }
            Either::Second(()) => {}
        }
    }
}
