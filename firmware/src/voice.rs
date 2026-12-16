//! Private experimental M17 and DMR voice (feature `voice`).
//!
//! **Receive.** The decoder's voice payloads come from the DSP task on [`RX`]:
//! M17 stream payloads (40 ms each) and DMR voice bursts (216 vocoder bits,
//! three AMBE+2 frames, 60 ms each).  The thread-mode [`task`] decodes M17
//! payloads with Codec 2 3200 (two 20 ms frames per 16-byte payload, or one for
//! `voice + data`) and DMR bursts with AMBE 2450 ([`ferrite_core::voice::decode_dmr_burst`]:
//! FEC 72->49 per frame then synthesis) into the 8 kHz [`PCM`] ring; the DSP
//! task upsamples it 6x (linear interpolation) to DAC1 and drives the audio
//! route (PC12 low, PB8/PE4 amplifier, PE1 unmuted, PE9 speaker; restored at
//! EOS, after 1 s of silence with no new bursts — DMR has no EOS frame — or
//! when the squelch closes).  The two codecs share one BSS arena
//! ([`ARENA`], about 11 KB, Codec 2 3200's size; AMBE 2450's 3,496 B fit
//! inside), initialised at boot and reinitialised on each switch of owner; the
//! voice task is its only user after start-up, so its ~10 KB codec stack never
//! runs in interrupt context or on the DSP task's stack.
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
use ferrite_core::voice::{decode_dmr_burst, decode_payload, Pcm, DMR_BYTES, DMR_SAMPLES, PAYLOAD_SAMPLES};
use ucodec2::Codec2_3200;

/// The shared codec arena: the largest codec state among the ones sharing it (Codec 2 3200, AMBE 2450,
/// the AMBE+2 encoder's 7,128 B).  `Ambe2450::STATE_BYTES` (3,496 B) and `AmbeEnc::STATE_BYTES` find room.
const ARENA_BYTES: usize = (Codec2_3200::STATE_BYTES + 7) & !7;
const _: () = assert!(core::mem::size_of::<Codec2_3200>() <= ARENA_BYTES);
const _: () = assert!(core::mem::size_of::<umbelib::Ambe2450>() <= ARENA_BYTES);
const _: () = assert!(core::mem::align_of::<umbelib::Ambe2450>() <= 8);
const _: () = assert!(core::mem::align_of::<Codec2_3200>() <= 8);
const _: () = assert!(core::mem::size_of::<uambe::AmbeEnc>() <= ARENA_BYTES);
const _: () = assert!(core::mem::align_of::<uambe::AmbeEnc>() <= 8);

/// Codec state, about 11 KB of RAM: Codec 2 3200 for M17 and AMBE 2450 for DMR,
/// one at a time.  Kept in BSS; initialised once at boot for M17 decode, then
/// reinitialised by the voice task whenever it hands the arena to the other
/// codec ([`Owner`]).  The voice task is its only user after start-up, so its
/// ~10 KB codec stack never runs in interrupt context or on the DSP task's stack.
#[repr(C, align(8))]
struct Arena([u8; ARENA_BYTES]);
static mut ARENA: Arena = Arena([0; ARENA_BYTES]);

/// Which codec currently owns the shared arena.  Switching reinitialises the
/// codec that takes it (Codec 2 3200 leaves decode state for encode state and
/// back; AMBE 2450 starts fresh from its seed when DMR replaces either).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    /// Codec 2 3200 in decoder state (boot leaves it here).
    M17Decode,
    /// Codec 2 3200 in encoder state (M17 voice TX).
    #[cfg(feature = "tx")]
    M17Encode,
    /// AMBE 2450 (DMR voice RX).
    Dmr,
    /// AMBE+2 encoder (DMR voice TX).
    #[cfg(feature = "tx")]
    DmrEncode,
}

/// The arena as Codec 2 3200's state.
///
/// SAFETY: only boot (single-threaded) or the voice task uses the arena, and
/// the `Owner` token on the voice task says which codec is live.
#[inline(always)]
unsafe fn codec2_mut() -> &'static mut Codec2_3200 {
    // SAFETY: the arena is 8-byte aligned and at least `size_of::<Codec2_3200>()`
    // bytes; the caller holds the single owner token.
    unsafe { &mut *(core::ptr::addr_of_mut!(ARENA) as *mut Codec2_3200) }
}

/// The arena as the AMBE 2450 decoder's state.
///
/// SAFETY: as [`codec2_mut`], with `Owner::Dmr` holding the token.
#[inline(always)]
unsafe fn ambe_mut() -> &'static mut umbelib::Ambe2450 {
    // SAFETY: the arena is 8-byte aligned and at least
    // `size_of::<Ambe2450>()` bytes; the caller holds the single owner token.
    unsafe { &mut *(core::ptr::addr_of_mut!(ARENA) as *mut umbelib::Ambe2450) }
}

/// The arena as the AMBE+2 encoder's state (DMR voice TX).
///
/// SAFETY: as [`codec2_mut`], with `Owner::DmrEncode` holding the token.
#[cfg(feature = "tx")]
#[inline(always)]
unsafe fn ambe_enc_mut() -> &'static mut uambe::AmbeEnc {
    // SAFETY: the arena is 8-byte aligned and at least
    // `size_of::<AmbeEnc>()` bytes; the caller holds the single owner token.
    unsafe { &mut *(core::ptr::addr_of_mut!(ARENA) as *mut uambe::AmbeEnc) }
}

/// The 8 kHz PCM ring and route request (shared: voice task pushes/reads, DSP fills/pushes).
static PCM: Mutex<M, RefCell<Pcm>> = Mutex::new(RefCell::new(Pcm::new()));

/// The DAC1-to-speaker route is up (the Radio task's `speaker()` leaves the amp alone meanwhile).
static ROUTE: AtomicBool = AtomicBool::new(false);

/// One frame for the voice task: an M17 stream payload or a DMR voice burst.
#[derive(Clone, Copy)]
pub enum VoiceFrame {
    /// An M17 stream frame's 16-byte payload.
    M17 {
        payload: [u8; 16],
        /// `DATA_TYPE_VOICE_DATA`: only the first 8 bytes are voice.
        voice_data: bool,
        end: bool,
    },
    /// A DMR voice burst's 216 vocoder bits, VS(215) first (three 72-bit AMBE+2 frames).
    Dmr { payload: [u8; DMR_BYTES] },
}

/// Voice frames waiting for the voice task: two deep (40 ms of M17, 120 ms of DMR).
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
    dmr: bool,
}

#[cfg(feature = "tx")]
static TX_STATE: Mutex<M, RefCell<TxState>> = Mutex::new(RefCell::new(TxState {
    lsf: [0; ferrite_core::voice::M17_LSF_BYTES],
    number: 0,
    active: false,
    end_sent: false,
    dmr: false,
}));

#[cfg(feature = "tx")]
static TX_END: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "tx")]
static TX_ABORT: AtomicBool = AtomicBool::new(false);

/// Initialise the codec state.  Called once from `main` before the executors
/// start, with the feature enabled.
pub fn boot() {
    // SAFETY: start-up is single-threaded here, before any executor or
    // interrupt can touch the arena.
    unsafe {
        codec2_mut().init();
    }
}

/// Hand an M17 voice payload from the DSP decoder callback to the voice task.
pub fn send(payload: &[u8; 16], voice_data: bool, end: bool) {
    let _ = RX.try_send(VoiceFrame::M17 { payload: *payload, voice_data, end });
}

/// Hand a DMR voice burst from the DSP decoder callback to the voice task.
/// Called from interrupt context: `try_send` only, no decoding here.
pub fn send_dmr(payload: &[u8; DMR_BYTES]) {
    let _ = RX.try_send(VoiceFrame::Dmr { payload: *payload });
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

/// Stop receive playback's buffer without touching a microphone capture a
/// transmit key-up has already started (the DSP task stops RX voice playback
/// when it takes the transmit generator, after the Radio task's `tx_begin`).
pub fn clear_rx() {
    PCM.lock(|p| {
        let mut p = p.borrow_mut();
        if !p.mic_mode() {
            p.stop();
        }
    });
}

/// Whether the hardware audio route is currently held for voice playback.
pub fn route_active() -> bool {
    ROUTE.load(Relaxed)
}

/// Put the RT-950 Pro's audio network on the voice receive route (`on`: DAC1
/// into the audio network, PC12 low; PB8 + PE4 amp on; PE1 unmuted; PE9
/// speaker) or back on the BK4829s (PC12 low, its idle state — high would
/// inject DAC1 into the BK4829s' microphone line; PE1 back to the accessory
/// detect; the Radio task's next `speaker()` pass restores the amp for
/// whatever the receiver hears).  Note DAC1 at PC12 low also reaches PA2 at
/// about -13 dB (the board's audio network is shared): decoded speech stays
/// below the DMR signal's eye and the PCM silence timeout ends a call.
pub fn route_hw(on: bool) {
    ROUTE.store(on, Relaxed);
    if on {
        crate::hal::audio::MIC_INJECT.write(false);
        crate::board::AMP_EN[0].write(true);
        crate::board::AMP_EN[1].write(true);
        crate::board::ACC_ROUTE.write(false);
        crate::board::SPEAKER_BT.write(false);
    } else {
        crate::hal::audio::MIC_INJECT.write(false);
        let acc = crate::chan::ACCESSORY.load(Relaxed) & ferrite_core::acc::ON != 0;
        crate::board::ACC_ROUTE.write(acc);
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
        s.dmr = false;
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

/// Begin DMR voice TX: resets the frame numbering and queues and puts the
/// PCM ring in microphone capture mode, as [`tx_begin`] does for M17.  The
/// AMBE+2 encoder state is initialised on the first encode (owner switch).
#[cfg(feature = "tx")]
pub fn tx_begin_dmr() -> bool {
    TX_END.store(false, Relaxed);
    TX_ABORT.store(false, Relaxed);
    TX_STATE.lock(|s| {
        let mut s = s.borrow_mut();
        s.lsf = [0; ferrite_core::voice::M17_LSF_BYTES];
        s.number = 0;
        s.active = true;
        s.end_sent = false;
        s.dmr = true;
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
/// PCM ring; wakes the voice task when a full frame (320 samples for M17, 160
/// for DMR's AMBE+2) is in.
#[cfg(feature = "tx")]
pub fn mic_push(samples: &[i16]) {
    let need = if TX_STATE.lock(|s| s.borrow().dmr) { uambe::SAMPLES_PER_FRAME } else { PAYLOAD_SAMPLES };
    let ready = PCM.lock(|p| {
        let mut p = p.borrow_mut();
        p.push_mic(samples);
        p.mic_len() >= need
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

/// Feed the DSP DMR voice generator from the encoded 9-byte frames while its ring has space.
#[cfg(feature = "tx")]
pub fn feed_dmr_gen(g: &mut ferrite_core::digitx::DmrVoiceGen) {
    TXQ.lock(|q| {
        let mut q = q.borrow_mut();
        while g.wants_frame() && q.len > 0 {
            let at = q.head as usize;
            let mut frame = [0u8; uambe::FRAME_BYTES];
            frame.copy_from_slice(&q.frames[at][..uambe::FRAME_BYTES]);
            let end = q.ends[at];
            if !g.push_frame(&frame, end) {
                break;
            }
            q.head = ((at + 1) % TXQ_LEN) as u8;
            q.len -= 1;
        }
    });
}

#[cfg(feature = "tx")]
fn txq_push(payload: &[u8; ferrite_core::voice::M17_PAYLOAD_BYTES], end: bool) -> bool {
    txq_push_bytes(&payload[..], end)
}

#[cfg(feature = "tx")]
fn txq_push_frame(frame: &[u8; uambe::FRAME_BYTES], end: bool) -> bool {
    txq_push_bytes(&frame[..], end)
}

#[cfg(feature = "tx")]
fn txq_push_bytes(bytes: &[u8], end: bool) -> bool {
    TXQ.lock(|q| {
        let mut q = q.borrow_mut();
        if q.len as usize >= TXQ_LEN {
            return false;
        }
        let at = (q.head as usize + q.len as usize) % TXQ_LEN;
        q.frames[at][..bytes.len()].copy_from_slice(bytes);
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
        if !s.dmr {
            s.number = (s.number + 1) & 0x7FFF;
        }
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
fn tx_encode_one(owner: &mut Owner, end: bool) -> Option<[u8; ferrite_core::voice::M17_PAYLOAD_BYTES]> {
    let mut pcm = [0i16; PAYLOAD_SAMPLES];
    let n = PCM.lock(|p| p.borrow_mut().pop_mic(&mut pcm));
    if !end && n < PAYLOAD_SAMPLES {
        return None;
    }
    // SAFETY: only the voice task uses the arena after boot's initialisation.
    let codec = unsafe { codec2_mut() };
    if *owner != Owner::M17Encode {
        codec.init();
        *owner = Owner::M17Encode;
    }
    let voice = ferrite_core::voice::encode_voice_samples(codec, &pcm);
    let lsf = TX_STATE.lock(|s| s.borrow().lsf);
    let number = tx_state_number();
    ferrite_core::voice::encode_voice_payload(&lsf, number, end, &voice)
}

/// Which input [`dmr_encode_one`] encodes: 160 captured microphone samples,
/// or one frame of zeros to flush the encoder's one-frame look-ahead at PTT
/// release.
#[cfg(feature = "tx")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum DmrIn {
    Mic,
    Zero,
}

/// Encode one 20 ms DMR frame on the voice task's stack: pops 160 microphone
/// samples (or zeros), runs `AmbeEnc::encode_with_scratch` with a local
/// `AmbeScratch` (10,968 B on this frame, never in BSS) and returns the 9-byte
/// AMBE+2 frame once the look-ahead yields one.  `Err(())` when fewer than 160
/// samples were waiting for [`DmrIn::Mic`].  Out of line so the scratch and the
/// encoder's buffers stay in their own frame, off the task future.
#[cfg(feature = "tx")]
#[inline(never)]
fn dmr_encode_one(owner: &mut Owner, input: DmrIn) -> Result<Option<[u8; uambe::FRAME_BYTES]>, ()> {
    let mut pcm = [0i16; uambe::SAMPLES_PER_FRAME];
    if input != DmrIn::Zero {
        let n = PCM.lock(|p| p.borrow_mut().pop_mic(&mut pcm));
        if n < uambe::SAMPLES_PER_FRAME {
            return Err(());
        }
    }
    let mut scratch = uambe::AmbeScratch::zeroed();
    // SAFETY: only the voice task uses the arena after boot's initialisation.
    let enc = unsafe { ambe_enc_mut() };
    if *owner != Owner::DmrEncode {
        enc.init();
        *owner = Owner::DmrEncode;
    }
    let mut out = [0u8; uambe::FRAME_BYTES];
    Ok(enc.encode_with_scratch(&mut scratch, &pcm, &mut out).then_some(out))
}

/// Wait for queue space and push one 9-byte DMR frame; `end` commits the end
/// of the stream (stop microphone capture and mark inactive).
#[cfg(feature = "tx")]
async fn wait_queue_space_dmr(frame: [u8; uambe::FRAME_BYTES], end: bool) {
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
        if txq_push_frame(&frame, end) {
            tx_commit(end);
            return;
        }
        embassy_time::Timer::after_millis(2).await;
    }
}

/// The voice task's transmit pump (feature `tx`): encodes available 40 ms
/// frames and pushes them to the generator's queue; on PTT release pads and
/// sends the EOS frame.  For DMR, encodes 20 ms frames through `uambe`, yields
/// to the thread executor after each frame (the AMBE+2 encode takes a good
/// part of its 20 ms, and the other thread tasks must run), and at PTT release
/// pushes one zero frame to flush the look-ahead (marked `end`, which makes the
/// generator pad any partial burst and send the Terminator).  Runs on the
/// thread-mode task, never in an interrupt.
#[cfg(feature = "tx")]
async fn tx_pump(owner: &mut Owner) {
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
        let dmr = TX_STATE.lock(|s| s.borrow().dmr);
        let end = TX_END.load(Relaxed);
        let end_sent = TX_STATE.lock(|s| s.borrow().end_sent);
        if dmr {
            if end && !end_sent {
                // Flush the encoder's one-frame look-ahead with a zero frame; the last queued
                // frame carries `end`, so the generator pads any partial burst and sends the
                // Terminator.  A PTT tapped before the look-ahead filled gets a valid silence
                // frame from a second zero frame instead.
                let frame = match dmr_encode_one(owner, DmrIn::Zero) {
                    Ok(Some(f)) => f,
                    Ok(None) => match dmr_encode_one(owner, DmrIn::Zero) {
                        Ok(Some(f)) => f,
                        _ => [0u8; uambe::FRAME_BYTES],
                    },
                    Err(()) => [0u8; uambe::FRAME_BYTES],
                };
                wait_queue_space_dmr(frame, true).await;
                return;
            }
            let avail = PCM.lock(|p| p.borrow().mic_len());
            if avail >= uambe::SAMPLES_PER_FRAME {
                match dmr_encode_one(owner, DmrIn::Mic) {
                    Ok(Some(frame)) => wait_queue_space_dmr(frame, false).await,
                    Ok(None) => {}
                    Err(()) => return,
                }
                // One frame per wake; when the microphone ring still has a full
                // frame, encode it at once.  The 20 ms frame clock is driven by
                // mic_push/TX_WAKE; an unconditional yield here let the UI task
                // take the 5 ms of slack and stretched the DMR burst cadence
                // past 60 ms (measured: 65-70 ms, hotspot could not decode).
                continue;
            }
            return;
        }
        let avail = PCM.lock(|p| p.borrow().mic_len());
        if avail >= PAYLOAD_SAMPLES {
            let Some(payload) = tx_encode_one(owner, false) else { return };
            wait_queue_space(payload, false, owner).await;
        } else if end && !end_sent {
            let Some(payload) = tx_encode_one(owner, true) else { return };
            wait_queue_space(payload, true, owner).await;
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
    _owner: &mut Owner,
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
fn handle(f: &VoiceFrame, owner: &mut Owner) {
    match *f {
        VoiceFrame::M17 { payload, voice_data, end } => {
            let mut pcm = [0i16; PAYLOAD_SAMPLES];
            // SAFETY: called only by the voice task after boot's initialisation;
            // the arena is its single owner from then on.
            let codec = unsafe { codec2_mut() };
            if *owner != Owner::M17Decode {
                codec.init(); // TX or DMR left the arena in another state: re-prime for M17 decode
                *owner = Owner::M17Decode;
            }
            let n = decode_payload(codec, &payload, voice_data, &mut pcm);
            PCM.lock(|p| {
                let mut p = p.borrow_mut();
                p.push(&pcm[..n]);
                if end {
                    p.end();
                }
            });
        }
        VoiceFrame::Dmr { payload } => handle_dmr(&payload, owner),
    }
}

/// Decode one DMR voice burst (27 bytes, three AMBE+2 frames) into 480 8 kHz
/// samples and push them into the PCM ring.  Out of line: its buffers and the
/// AMBE 2450 decoder stack live on the voice task's stack, not in the task future.
#[inline(never)]
fn handle_dmr(payload: &[u8; DMR_BYTES], owner: &mut Owner) {
    let mut pcm = [0i16; DMR_SAMPLES];
    // SAFETY: called only by the voice task; the arena is its single owner.
    let ambe = unsafe { ambe_mut() };
    if *owner != Owner::Dmr {
        ambe.init();
        *owner = Owner::Dmr;
    }
    let n = decode_dmr_burst(ambe, payload, &mut pcm);
    PCM.lock(|p| p.borrow_mut().push(&pcm[..n]));
}

/// The voice task (thread-mode executor): M17 voice payloads decoded with
/// Codec 2 3200 and DMR voice bursts decoded with AMBE 2450 (the two share one
/// arena) into the PCM ring, and with `tx` the microphone frames encoded and
/// queued for the M17 voice generator.  Its ~10 KB codec stack never runs in
/// interrupt context, so it cannot nest on the UI task's stack or slow the DSP
/// task's capture and DAC halves.
#[embassy_executor::task]
pub async fn task() {
    let mut owner = Owner::M17Decode;
    loop {
        #[cfg(feature = "tx")]
        if tx_running() {
            tx_pump(&mut owner).await;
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
                handle(&f, &mut owner);
                // One frame per turn: a queued DMR burst must not hold the thread executor (UI, link and the
                // watchdog's feed) while the next one arrives.
                embassy_futures::yield_now().await;
            }
            Either::Second(()) => {}
        }
    }
}
