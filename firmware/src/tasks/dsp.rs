//! DSP: audio from ADC1 (PA2, the BK4829s' EARO) through the 4:1 step into the one decoder slot, and AFSK out
//! of DAC1 (APRS-1, APRS-14; roadmap 2f, 5b, 5c). Runs on its own interrupt executor, above the Radio task's (decision 357).
//!
//! - **Receive:** while a decoder runs, the capture runs ([`hal::audio`]); each 8 ms half goes through
//!   [`Decim`] to the slot. An AFSK frame with a good CRC goes to the UI task's APRS task through [`APRS_RX`], a
//!   page to the UI task through [`PAGES`].
//! - **One slot, two wanting it (DEC-18):** the UI task asks for APRS's AFSK when APRS is decoding, else for the
//!   active slot's DMR/M17 decoder, and for the pager decoder; APRS comes first (APRS mode gives it slot C), the
//!   pagers get the slot whenever APRS doesn't want it. Background jobs on watched slots (roadmap 6f) will share
//!   it more finely.
//! - **Transmit:** the UI task keys slot C, then hands a frame to [`AFSK_TX`]; it is played from TX delay's
//!   flags to the end (the flags cover the key-up), PC12 high meanwhile, and [`AFSK_DONE`] says it's out so the
//!   UI task unkeys. Receiving pauses while it plays.
//! - **Transmit test (TERM-33, TERM-34, the tx-bench build; TERM-38):** the Radio task, after a PTT key-up with `txtest` armed,
//!   signals [`TXTEST`] with the generator to play (a test signal at the arming's level, made a sample at a time:
//!   [`ferrite_core::txtest::Gen`]); a new generator while one plays takes over at the next half (the suite's
//!   steps, DAC1 running throughout); None at the release stops it. Receiving pauses while it plays, as for AFSK.

use crate::chan::DSP;
use crate::hal::{adc, audio, clock};
use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use embassy_futures::select::{select, select3, select4, Either, Either3, Either4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex as M;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use ferrite_app::aprs_live::FRAME_MAX;
use ferrite_core::audio::{afsk_tx_at, burst_bits, to_dac, uafsk, Decim, RxEq, TxBits, BLOCK_DAC, BLOCK_IN, BLOCK_OUT, BURST_MAX};
use ferrite_core::decoders::{Claim, Decoder, Found, Page};
use ferrite_core::ifrx::IfDemod;
use ferrite_core::msg::{DecoderKind, DspCmd};

/// An AX.25 frame without its FCS, as the demodulator gives it and the modulator takes it.
#[derive(Clone, Copy)]
pub struct Frame {
    pub len: u16,
    /// Transmit: the flags ahead of it, in 10 ms (KISS's TX delay; 30 = 300 ms, KISS-2's default).
    pub txdelay_10ms: u8,
    /// Transmit: FX.25 check bytes (16, 32, 64), or 0 for plain AX.25 (APRS-45).
    pub fx25: u8,
    /// Transmit: the AFSK level (APRS-49: 0 Low, 1 Mid, 2 High).
    pub level: u8,
    pub b: [u8; FRAME_MAX],
}

impl Frame {
    pub fn bytes(&self) -> &[u8] {
        &self.b[..self.len as usize]
    }
}

/// KISS-14 (decision 516): what one key-up sends: one frame (ours, or a KISS client's), or a KISS client's frames
/// back to back, each after its 2-byte length (`ferrite_core::audio::burst_push`), [`BURST_MAX`] bytes at most.
#[derive(Clone, Copy)]
pub struct Burst {
    pub len: u16,
    /// The flags ahead of it, in 10 ms (the TX delay: KISS's, or 0 5 9 3's).
    pub txdelay_10ms: u8,
    /// FX.25 check bytes (16, 32, 64) for a frame alone, or 0 for plain AX.25 (APRS-45).
    pub fx25: u8,
    /// The AFSK level (APRS-49: 0 Low, 1 Mid, 2 High).
    pub level: u8,
    pub b: [u8; BURST_MAX],
}

/// What the decoder heard, for the APRS task: a frame, or an FX.25 block for it to correct (APRS-44: 0.27 to 1.03
/// M instructions, 3 to 13 ms at 120 MHz, too long for this task's 8 ms halves).
pub enum Heard {
    Frame(Frame),
    Fx25(uafsk::Fx25Block),
    /// APRS-56: a packet heard but not decoded (bad FCS on every slicer) and the audio's peak (0-32767) then, for
    /// the decode log.
    Miss(uafsk::Miss, u16),
}

/// Frames heard, to the UI task's APRS task: two deep (a second waits while the first is read; 672 B).
/// Voice branch: one slot under `voice` (saves about one frame buffer).
#[cfg(not(feature = "voice"))]
const APRS_RX_DEPTH: usize = 2;
#[cfg(feature = "voice")]
const APRS_RX_DEPTH: usize = 1;
pub static APRS_RX: Channel<M, Heard, APRS_RX_DEPTH> = Channel::new();
/// A frame to send on the transmission the UI task just keyed, and its "sent" (true) or "not sent" (false).
pub static AFSK_TX: Signal<M, Burst> = Signal::new();
pub static AFSK_DONE: Signal<M, bool> = Signal::new();
/// TERM-33, TERM-34: the transmit test's generator to play now (Some, from the key-up; another Some takes over
/// seamlessly) or to stop (None, at the release), and the equaliser its samples go through (TERM-33.16).
#[cfg(all(feature = "tx", feature = "bench"))]
pub static TXTEST: Signal<M, Option<(ferrite_core::txtest::Gen, ferrite_core::txeq::Eq)>> = Signal::new();
/// M17-1, DMR-1: the digital mode's generator to play on DAC1, from the Radio task's data key-up, and its end
/// (true when the whole transmission, EoT/slots included, went out).
#[cfg(feature = "tx")]
pub static DIGI_TX: Signal<M, ferrite_core::digitx::DigiGen> = Signal::new();
#[cfg(feature = "tx")]
pub static DIGI_DONE: Signal<M, bool> = Signal::new();
/// M17 voice TX abort (PTT cut, timeout, safe state): stops the DSP's voice
/// playback and microphone capture at once.
#[cfg(all(feature = "tx", feature = "voice"))]
pub static VOICE_TX_ABORT: Signal<M, ()> = Signal::new();
/// One capture half, ms (the blocks [`audio::ADC_HALF`] marks: 8 ms, decision 358).
const HALF_MS: u32 = BLOCK_IN as u32 * 1_000 / ferrite_core::audio::ADC_HZ;
/// SSTV-2: received rows for the UI task, a ring of four (it takes each within a few ms; rows come 75 ms apart at
/// the soonest), and the events naming them (`ferrite_core::sstv::Event`). Voice branch: one row under `voice`
/// (saves 1,920 B of static RAM; a slow UI pass may overwrite an unread row).
#[cfg(not(feature = "voice"))]
pub const SSTV_RING: usize = 4;
#[cfg(feature = "voice")]
pub const SSTV_RING: usize = 1;
pub static SSTV_ROWS: embassy_sync::blocking_mutex::Mutex<M, RefCell<[[u16; ferrite_core::sstv::WIDTH]; SSTV_RING]>> =
    embassy_sync::blocking_mutex::Mutex::new(RefCell::new([[0; ferrite_core::sstv::WIDTH]; SSTV_RING]));
pub static SSTV_EV: Channel<M, ferrite_core::sstv::Event, 8> = Channel::new();
/// SSTV-5: a picture to send on the transmission the UI task just keyed; stop it (SSTV-5.4); its end (true: all of
/// it); and the frame being sent.
pub static SSTV_TX: Signal<M, ferrite_core::sstv::Send> = Signal::new();
pub static SSTV_STOP: AtomicBool = AtomicBool::new(false);
pub static SSTV_DONE: Signal<M, bool> = Signal::new();
pub static SSTV_FRAME: AtomicU32 = AtomicU32::new(0);
/// ACARS-11: a frame's bytes after SOH (up to its CRC) and how many.
#[derive(Clone, Copy)]
pub struct AcarsFrame {
    pub len: u8,
    pub b: [u8; ferrite_core::acarsrx::FRAME_MAX],
}

/// ACARS-11: frames heard, to the UI task: two deep (476 B; bursts come a few seconds apart at the most).
/// Voice branch: one slot each under `voice` (saves one frame/page buffer per queue).
#[cfg(not(feature = "voice"))]
const ACARS_RX_DEPTH: usize = 2;
#[cfg(feature = "voice")]
const ACARS_RX_DEPTH: usize = 1;
pub static ACARS_RX: Channel<M, AcarsFrame, ACARS_RX_DEPTH> = Channel::new();
/// Pages heard, to the UI task (DEC-7): two deep, 144 B.
#[cfg(not(feature = "voice"))]
const PAGES_DEPTH: usize = 2;
#[cfg(feature = "voice")]
const PAGES_DEPTH: usize = 1;
pub static PAGES: Channel<M, Page, PAGES_DEPTH> = Channel::new();
/// LINK-13.4: blocks made; dropped (the queue below full: the cable's ring had no room for 128 ms); and the times
/// a block waited (the ring full, or a thread-mode writer mid-frame). The readback's `audio` line.
pub static AUDIO_MADE: AtomicU32 = AtomicU32::new(0);
pub static AUDIO_DROPS: AtomicU32 = AtomicU32::new(0);
pub static AUDIO_WAITS: AtomicU32 = AtomicU32::new(0);
/// TERM-32.1 (decision 294): raw PA2 counts at a rail since power-on, the loudest sample of the last second (after
/// the DC is taken off, full scale 32767), and the stream's gain (Q8, LINK-13.8). The readback's `audio` line.
pub static AUDIO_CLIPS: AtomicU32 = AtomicU32::new(0);
pub static AUDIO_PEAK: AtomicU32 = AtomicU32::new(0);
pub static AUDIO_GAIN: AtomicU32 = AtomicU32::new(ferrite_core::rxlevel::UNITY as u32);
/// PWR-26.4: how often (in capture halves: 10 s) a capture running at 24 MHz asks again for the build's speed.
const RECHECK_HALVES: u32 = 10_000 / HALF_MS;
/// The peak's window, in capture halves: one second.
const PEAK_HALVES: u32 = 1_000 / HALF_MS;
/// The miss log's level buckets (`lvl`), in capture halves: 64 ms each.
const LVL_HALVES: u32 = 64 / HALF_MS;
/// Decision 290: blocks waiting for room in `TERM_OUT`, at most this many (128 ms of 16 ms blocks, decision 330),
/// each with what it was heard from.
const AUDIO_QUEUE: usize = 8;
/// A keep-alive this many blocks apart while nothing is heard (about 1 s, LINK-13.4).
const KEEPALIVE_BLOCKS: u8 = (ferrite_core::rxaudio::RATE_HZ as usize / ferrite_core::rxaudio::BLOCK) as u8;

/// Decision 290: the DSP task's own sender of receive audio. Blocks are framed and put straight into the cable's
/// output ring (its transmit interrupt sends them), never waiting for the UI task, whose redraws took longer than
/// the old six-block hand-off held. A block waits here only while the ring is full or a thread-mode writer is
/// mid-frame ([`crate::chan::TERM_OUT_LOCK`]).
struct AudioOut {
    q: [(ferrite_core::rxaudio::Block, u16); AUDIO_QUEUE],
    head: u8,
    n: u8,
    seq: u16,
    quiet: u8,
}

impl AudioOut {
    fn new() -> Self {
        AudioOut { q: [([0; ferrite_core::rxaudio::BLOCK], 0); AUDIO_QUEUE], head: 0, n: 0, seq: 0, quiet: 0 }
    }

    /// One whole frame into `TERM_OUT`, or nothing (`false`).
    fn put(&mut self, src: u16, blk: Option<&ferrite_core::rxaudio::Block>) -> bool {
        let (slot, flags) = ferrite_core::rxaudio::unpack_source(src);
        let mut w = [0u8; ferrite_core::link::MAX_WIRE];
        let Some(k) = ferrite_core::rxaudio::frame(self.seq, slot, flags, blk, &mut w) else { return false };
        if !to_cable(&w[..k]) {
            return false;
        }
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// A block made: queued if something is heard (the oldest dropped when full), a keep-alive about once a second
    /// otherwise; then as many queued as fit go out.
    fn block(&mut self, b: &ferrite_core::rxaudio::Block) {
        let src = crate::chan::AUDIO_SRC.load(Relaxed);
        if ferrite_core::rxaudio::unpack_source(src).1 & ferrite_core::rxaudio::SQ_OPEN != 0 {
            if self.n as usize == AUDIO_QUEUE {
                AUDIO_DROPS.fetch_add(1, Relaxed); // the oldest goes: the PC hears a gap
                self.head = (self.head + 1) % AUDIO_QUEUE as u8;
                self.n -= 1;
            }
            self.q[(self.head + self.n) as usize % AUDIO_QUEUE] = (*b, src);
            self.n += 1;
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(1);
            if self.quiet >= KEEPALIVE_BLOCKS && self.n == 0 && self.put(src, None) {
                self.quiet = 0;
            }
        }
        self.drain(true);
    }

    /// As many queued as fit go out. `fresh`: a block was just made (a block still left then counts as waiting);
    /// else the capture half's retry (decision 331), which keeps the ring topped up between blocks.
    fn drain(&mut self, fresh: bool) {
        while self.n > 0 {
            let (b, src) = self.q[self.head as usize];
            if !self.put(src, Some(&b)) {
                if fresh {
                    AUDIO_WAITS.fetch_add(1, Relaxed);
                }
                return;
            }
            self.head = (self.head + 1) % AUDIO_QUEUE as u8;
            self.n -= 1;
        }
    }
}
/// A whole link frame into the cable's send ring (decision 290), or nothing (`false`): not while the bring-up log has
/// the cable, a thread-mode writer is mid-frame, or the ring lacks room. Decision 331: room for the frame and one
/// more of the session's ([`ferrite_core::link::MAX_WIRE`]) stays free, so a session that found room for its answer
/// before working it out still finds it after, whatever audio went in meanwhile.
fn to_cable(w: &[u8]) -> bool {
    use crate::chan::{TERM_OUT, TERM_OUT_LOCK};
    if crate::bringup::ON.load(Relaxed)
        || TERM_OUT_LOCK.load(core::sync::atomic::Ordering::SeqCst)
        || (TERM_OUT.room() as usize) < w.len() + ferrite_core::link::MAX_WIRE
    {
        return false;
    }
    for &b in w {
        TERM_OUT.put(b);
    }
    crate::hal::uart::tx_ring(crate::report::UART_CPS, &TERM_OUT);
    true
}

/// LINK-13.9 (decision 307): blocks of the bench's raw stream waiting for room in `TERM_OUT`, at most this many
/// (38 ms at 12 kHz, 28 ms at 16 kHz; the ring itself holds four more).
#[cfg(feature = "bench")]
const RAW_QUEUE: usize = 3;

/// LINK-13.9: the bench's raw receive audio, framed and sent by this task as the listening stream is: every block,
/// whatever the squelch; the oldest dropped when the queue is full (the PC sees the gap in the sample index).
#[cfg(feature = "bench")]
struct RawOut {
    pack: ferrite_core::rawaudio::Packer,
    q: [(ferrite_core::rawaudio::Block, u16); RAW_QUEUE],
    head: u8,
    n: u8,
    seq: u16,
}

#[cfg(feature = "bench")]
impl RawOut {
    fn new(mode: u8) -> Self {
        let p = ferrite_core::rawaudio::Packer::new(mode);
        let blank = ferrite_core::rawaudio::Block { first: 0, clipped: false, bytes: [0; ferrite_core::rawaudio::BLOCK_BYTES] };
        RawOut { pack: p, q: [(blank, 0); RAW_QUEUE], head: 0, n: 0, seq: 0 }
    }

    /// A chunk of decoder samples in; the blocks made queued, and as many as fit sent. In a frame of its own
    /// (ferrite#471): inlined, its wire buffer sat in the task's poll frame on every block.
    #[inline(never)]
    fn chunk(&mut self, x: &[i16]) {
        let (q, head, n) = (&mut self.q, &mut self.head, &mut self.n);
        for &s in x {
            self.pack.push(s, |b| {
                AUDIO_MADE.fetch_add(1, Relaxed);
                if *n as usize == RAW_QUEUE {
                    AUDIO_DROPS.fetch_add(1, Relaxed);
                    *head = (*head + 1) % RAW_QUEUE as u8;
                    *n -= 1;
                }
                q[(*head + *n) as usize % RAW_QUEUE] = (*b, crate::chan::AUDIO_SRC.load(Relaxed));
                *n += 1;
            });
        }
        while self.n > 0 {
            let (b, src) = &self.q[self.head as usize];
            let (slot, flags) = ferrite_core::rxaudio::unpack_source(*src);
            let mut w = [0u8; ferrite_core::link::MAX_WIRE];
            let Some(k) = ferrite_core::rawaudio::frame(self.seq, slot, flags, b, &mut w) else { return };
            if !to_cable(&w[..k]) {
                AUDIO_WAITS.fetch_add(1, Relaxed);
                return;
            }
            self.seq = self.seq.wrapping_add(1);
            self.head = (self.head + 1) % RAW_QUEUE as u8;
            self.n -= 1;
        }
    }
}

/// LINK-13.4, LINK-13.9: the stream to the PC. One place in the task's future for any: the raw stream's coder and
/// queue sit where the listening stream's do. Boxing a variant isn't an option here: the room is the task's static
/// future, held whichever runs.
#[allow(clippy::large_enum_variant)]
enum Stream {
    Off,
    Listen { pack: ferrite_core::rxaudio::Packer, sender: AudioOut, agc: ferrite_core::rxlevel::Agc },
    #[cfg(feature = "bench")]
    Raw(RawOut),
}

impl Stream {
    /// Changed in place, in a frame of its own (ferrite#73, as `Decoder::set`): built by value in the task's poll,
    /// the stream's queue (about 1.6 KB) sat in that frame on every block of audio.
    #[inline(never)]
    fn set(&mut self, mode: u8) {
        *self = Stream::Off;
        *self = Stream::new(mode);
    }

    fn new(mode: u8) -> Self {
        match mode {
            0 => Stream::Off,
            #[cfg(feature = "bench")]
            m if ferrite_core::rawaudio::rate(m).is_some() => Stream::Raw(RawOut::new(m)),
            _ => Stream::Listen { pack: ferrite_core::rxaudio::Packer::new(), sender: AudioOut::new(), agc: ferrite_core::rxlevel::Agc::new() },
        }
    }
}

/// TERM-44 (decision 315): the receive level meter's last report, for the Radio task's answer.
#[cfg(feature = "bench")]
static METER: embassy_sync::blocking_mutex::Mutex<M, core::cell::Cell<ferrite_core::rxmeter::Report>> =
    embassy_sync::blocking_mutex::Mutex::new(core::cell::Cell::new(ferrite_core::rxmeter::Report::OFF));

/// TERM-44: `meter on` zeroes the report, `meter off` keeps its bins.
#[cfg(feature = "bench")]
pub fn meter_reset(on: bool) {
    METER.lock(|m| {
        let r = m.get();
        m.set(if on { ferrite_core::rxmeter::FRESH.report } else { ferrite_core::rxmeter::Report { on: false, ..r } });
    });
}

/// TERM-44: a capture half through the meter, in a frame of its own (ferrite#471: inlined, the meter's report
/// copies sat in the DSP task's poll frame on every block).
#[cfg(feature = "bench")]
#[inline(never)]
fn meter_half(m: &mut ferrite_core::rxmeter::Meter, base: usize) {
    for s in &audio::ADC_BUF[base..base + BLOCK_IN] {
        if m.push(s.load(Relaxed)) {
            let r = m.report;
            METER.lock(|c| c.set(r));
        }
    }
}

/// TERM-44: the meter's last report.
#[cfg(feature = "bench")]
pub fn meter_report() -> ferrite_core::rxmeter::Report {
    METER.lock(|m| m.get())
}

/// Decision 316: the decimator for the listening mode: the data path (flat to 8 kHz) under the bench's raw stream
/// (LINK-13.9) and the two 4FSK decoders (M17-1, DMR-1: a 9600 bit/s stream's shaping reaches 4 kHz, where the
/// voice path's 3.1 kHz wall would take the outer symbols' edges), the decoders' own otherwise. The decoders take
/// the same samples.
fn decim(listen: u8, kind: DecoderKind) -> Decim {
    #[cfg(feature = "bench")]
    if ferrite_core::rawaudio::rate(listen).is_some() {
        return Decim::wide();
    }
    let _ = listen;
    if kind.data() {
        return Decim::wide();
    }
    Decim::new()
}

/// Frames decoded and dropped (the UI hadn't taken the last two). APRS-56: with the frames that failed their FCS
/// (an AX.25 address field: packets missed; none: noise between chance flags) and the FX.25 blocks the APRS task
/// couldn't correct, counted since power-on for the readback's `decode` line.
pub static FRAMES: AtomicU32 = AtomicU32::new(0);
pub static DROPPED: AtomicU32 = AtomicU32::new(0);
pub static MISSED: AtomicU32 = AtomicU32::new(0);
pub static NOISE: AtomicU32 = AtomicU32::new(0);
pub static FX25_FAILED: AtomicU32 = AtomicU32::new(0);
/// PWR-26.9.1: the last and the longest time from the APRS slot's squelch opening to the capture running, ms.
pub static CAPTURE_MS: AtomicU32 = AtomicU32::new(0);
pub static CAPTURE_MAX_MS: AtomicU32 = AtomicU32::new(0);
/// M17-1, DMR-1: whether a 4FSK decoder has the slot. The Radio task reads it in its receive tick: the chip that
/// feeds ADC1 then takes the BK4829's data route instead of the voice one, and its REG_2B/REG_43 the data set-up
/// (`Radio::data_af`). Set by this task, the slot's owner (DEC-18).
pub static DATA_RX: AtomicBool = AtomicBool::new(false);
/// M17-1: the M17 decoder has the slot and wants the BK4829's mixer output (REG_47 route 4) at an 8 kHz low IF.
/// The Radio task reads this to tune the active M17 slot's chip 8 kHz low; DMR and every other mode leave it
/// false and keep their route and tuning.
pub static M17_IF_WANT: AtomicBool = AtomicBool::new(false);
/// M17-1: the Radio task has the chip on the low-IF tune and route 4 (and the data AF set-up). The DSP task uses
/// [`IfDemod`] on the ADC halves only while this is true, and resets it whenever [`M17_IF_GEN`] changes.
pub static M17_IF_READY: AtomicBool = AtomicBool::new(false);
/// M17-1: bumped by the Radio task on every low-IF tune (a retune, a slot change) and when the IF route comes on,
/// so the DSP task restarts its filter/discriminator on samples from the new tune.
pub static M17_IF_GEN: AtomicU32 = AtomicU32::new(0);
/// M17-1, DMR-1: what the 4FSK decoders last found, to the Radio task (four deep: a burst every 30 ms at the
/// most, and the Radio task drains them each pass). The findings' types are `Msg`'s, so the logic and the
/// simulator can use them without an executor.
#[cfg(not(feature = "voice"))]
const DIGI_RX_DEPTH: usize = 4;
#[cfg(feature = "voice")]
const DIGI_RX_DEPTH: usize = 1;
pub static DIGI_RX: Channel<M, ferrite_core::msg::DigiFound, DIGI_RX_DEPTH> = Channel::new();
/// M17-1, DMR-1: the parts of a short message the SMS screen wrote, from the UI task to the Radio task, which
/// puts it in its ring as pending (no transmission exists yet). Eight parts hold one message and a half; the UI
/// task sends one message's parts in the pass it takes OK.
pub static DIGI_SMS: Channel<M, ferrite_core::msg::DigiSmsPart, 8> = Channel::new();
/// The 4FSK decoders' findings since power-on: frames and bursts, and the text messages among them. The M17 and
/// DMR screens show the last of each from [`ferrite_core::msg::LiveAll::digi`]; these count what reached the slot
/// so the bench's readback can say the chain runs.
pub static M17_FRAMES: AtomicU32 = AtomicU32::new(0);
pub static DMR_FRAMES: AtomicU32 = AtomicU32::new(0);
pub static MESSAGES: AtomicU32 = AtomicU32::new(0);
/// APRS-56.4: the receive path's later stages, counted since power-on: the AFSK capture starting on the APRS
/// squelch, and the demodulator hearing 1200-baud data (each start of its carrier detect). With the squelch's
/// opens (SQL-19.4), a packet lost shows where: no open, no capture, nothing heard, or heard but not framed.
pub static CAPTURES: AtomicU32 = AtomicU32::new(0);
/// APRS-56.7 (ferrite#566): captures found dead (running, but no half for [`CAPTURE_DEAD_MS`]) and started again.
/// A shared register written back stale (ADC1's CTRL2, the APB clock enables) left the capture running with no
/// samples, and APRS deaf until a restart; `hal::modify_shared` closes that, and this catches whatever else does it.
pub static CAPTURE_RESTARTS: AtomicU32 = AtomicU32::new(0);
/// A capture announces a half every 8 ms; none for this long and it's dead.
pub const CAPTURE_DEAD_MS: u64 = 100;
pub static HEARD: AtomicU32 = AtomicU32::new(0);
/// APRS-56.4: the longest a capture half waited for the DSP task after its interrupt, and the longest the task
/// spent on one, us since power-on: a half is 8 ms, so their sum over that loses audio (`late`).
#[cfg(feature = "bench")]
pub static WAKE_MAX_US: AtomicU32 = AtomicU32::new(0);
/// APRS-56.4, the last capture's timeline: the APRS squelch's lag (its first open reading to the slot opening, ms:
/// the Radio task's), the Radio task's tick period then (10 or 50 ms: a reading can be that late), and the time
/// from the capture starting to the demodulator first hearing data (ms; 0 when it already heard data in the
/// first half: the capture began inside the preamble or later).
pub static SQ_LAG_MS: AtomicU32 = AtomicU32::new(0);
pub static TICK_PERIOD_MS: AtomicU32 = AtomicU32::new(0);
pub static FIRST_DATA_MS: AtomicU32 = AtomicU32::new(0);

/// Decoder samples through the slot's decoder: what it finds to the APRS task, the pager's to the UI task, and the
/// demodulator's carrier detect counted (APRS-56.4). `level`: the miss log's peak; `since_cap`: decoder samples since
/// the capture began, until data is first heard. Out of line: the live path, the backlog and the drain share it.
#[inline(never)]
fn feed(slot: &mut Decoder, x: &[i16], level: u16, heard: &mut bool, since_cap: &mut Option<u32>) {
    slot.push(x, |f| match f {
        Found::Frame(b) => frame_found(b),
        Found::Fx25(b) => fx25_found(b),
        Found::Miss(m) => miss_found(m, level),
        Found::Call(_) => {} // DSC: roadmap 6c
        Found::SstvStart(_) | Found::SstvLine(..) | Found::SstvEnd(_) => sstv_found(f),
        Found::Acars(b) => acars_found(b),
        Found::M17(m) => m17_found(m),
        Found::Dmr(d) => dmr_found(d),
    });
    let at = since_cap.map(|s| s * 1_000 / ferrite_core::decoders::RATE_HZ);
    if let Some(s) = since_cap {
        *s += x.len() as u32;
    }
    let busy = slot.busy();
    if busy && !*heard {
        HEARD.fetch_add(1, Relaxed); // APRS-56.4
        if let Some(ms) = at {
            FIRST_DATA_MS.store(ms, Relaxed); // the start of the chunk it was heard in
            *since_cap = None;
        }
    }
    *heard = busy;
}

/// What the decoder found, to the task that takes it, each in a frame of its own (ferrite#73): built inline, the
/// frames' copies for the queues (a frame, a block, ACARS's) all sat in `feed`'s frame on every block of audio, on
/// the stack the DSP task's interrupt adds to whatever it preempts.
#[inline(never)]
fn frame_found(b: &[u8]) {
    FRAMES.fetch_add(1, Relaxed);
    let mut fr = Frame { len: b.len().min(FRAME_MAX) as u16, txdelay_10ms: 0, fx25: 0, level: 1, b: [0; FRAME_MAX] };
    fr.b[..fr.len as usize].copy_from_slice(&b[..fr.len as usize]);
    if APRS_RX.try_send(Heard::Frame(fr)).is_err() {
        DROPPED.fetch_add(1, Relaxed);
    }
}

#[inline(never)]
fn fx25_found(b: &uafsk::Fx25Block) {
    if APRS_RX.try_send(Heard::Fx25(*b)).is_err() {
        DROPPED.fetch_add(1, Relaxed);
    }
}

#[inline(never)]
fn miss_found(m: &uafsk::Miss, level: u16) {
    // APRS-56.1: an AX.25 address field, a packet missed; none, a packet whose start was lost (or chance flags in
    // noise): counted apart, both logged (0 5 9 8; rare, Alex, Nov 4)
    if m.addresses { &MISSED } else { &NOISE }.fetch_add(1, Relaxed);
    let _ = APRS_RX.try_send(Heard::Miss(*m, level)); // only for the log: a full queue skips it
}

#[inline(never)]
fn acars_found(b: &[u8]) {
    FRAMES.fetch_add(1, Relaxed);
    let mut fr = AcarsFrame { len: b.len().min(ferrite_core::acarsrx::FRAME_MAX) as u8, b: [0; ferrite_core::acarsrx::FRAME_MAX] };
    fr.b[..fr.len as usize].copy_from_slice(&b[..fr.len as usize]);
    if ACARS_RX.try_send(fr).is_err() {
        DROPPED.fetch_add(1, Relaxed);
    }
}

/// M17-1: a frame heard, counted (with the messages among them) for the readback; the frame itself goes to the
/// Radio task, whose snapshot carries its callsigns, its kind and its text to the M17 screen.
#[inline(never)]
fn m17_found(f: &ferrite_core::decoders::M17Frame) {
    M17_FRAMES.fetch_add(1, Relaxed);
    if !f.sms.is_empty() {
        MESSAGES.fetch_add(1, Relaxed);
    }
    // Voice branch: a voice (or voice+data) stream payload goes to the voice task for Codec 2 decoding; the
    // finding itself still goes to the Radio task for the M17 screen.
    #[cfg(feature = "voice")]
    if let Some(payload) = f.voice {
        crate::voice::send(&payload, f.data_type == ferrite_core::voice::M17_DATA_TYPE_VOICE_DATA, f.end);
    }
    // A full queue drops it: the screen then keeps the frame before, and the count above still says it came.
    let _ = DIGI_RX.try_send(ferrite_core::msg::DigiFound::M17(*f));
}

/// DMR-1: a burst heard, counted the same way, and handed over the same.
#[inline(never)]
fn dmr_found(f: &ferrite_core::decoders::DmrFrame) {
    DMR_FRAMES.fetch_add(1, Relaxed);
    if matches!(f.data, ferrite_core::decoders::DmrData::Sms { text, .. } if !text.is_empty()) {
        MESSAGES.fetch_add(1, Relaxed);
    }
    // Voice branch: a voice burst's 216 vocoder bits go to the voice task for AMBE 2450 decoding; the finding
    // itself still goes to the Radio task for the DMR screen.
    #[cfg(feature = "voice")]
    if let Some(payload) = f.voice {
        crate::voice::send_dmr(&payload);
    }
    let _ = DIGI_RX.try_send(ferrite_core::msg::DigiFound::Dmr(*f));
}

/// SSTV-2: the decoder's news to the UI task; a row into the ring first. A full queue drops it (the picture keeps
/// a gap).
#[inline(never)]
fn sstv_found(f: Found) {
    use ferrite_core::sstv::Event;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let ev = match f {
        Found::SstvStart(vis) => Event::Start(vis),
        Found::SstvEnd(whole) => Event::End(whole),
        Found::SstvLine(y, px) => {
            let i = NEXT.fetch_add(1, Relaxed) % SSTV_RING as u32;
            SSTV_ROWS.lock(|r| r.borrow_mut()[i as usize] = *px);
            Event::Line(y, i as u8)
        }
        _ => return,
    };
    if SSTV_EV.try_send(ev).is_err() {
        DROPPED.fetch_add(1, Relaxed);
    }
}

#[cfg(feature = "bench")]
pub static WORK_MAX_US: AtomicU32 = AtomicU32::new(0);

/// Voice branch: fill one DAC half with 48 kHz samples from the M17 voice PCM ring (zeros when it has none).
#[cfg(feature = "voice")]
#[inline(never)]
fn voice_fill_half(half: usize) {
    let mut pcm = [0i16; BLOCK_DAC];
    let n = crate::voice::fill(&mut pcm);
    for (i, d) in audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC].iter().enumerate() {
        let s = if i < n { pcm[i] } else { 0 };
        d.store(to_dac(s), Relaxed);
    }
}

/// Voice branch: one silent DAC half (mid-scale).
#[cfg(feature = "voice")]
#[inline(never)]
fn voice_silence_half(half: usize) {
    for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
        d.store(to_dac(0), Relaxed);
    }
}

/// Voice branch: start DAC1 for M17 voice receive when the PCM ring asks for the route: both halves prefilled,
/// PC12 low and the audio network switched to DAC1 (amp on, unmuted, speaker).
#[cfg(feature = "voice")]
#[inline(never)]
async fn voice_start(playing: &mut bool, tail: &mut u8) {
    if *playing || !crate::voice::wanted() {
        return;
    }
    voice_fill_half(0);
    voice_fill_half(1);
    clock::for_audio().await; // PWR-26.4 (the capture already keeps the audio speed up)
    audio::DAC_HALF.reset();
    audio::play_start_voice();
    crate::voice::route_hw(true);
    *playing = true;
    *tail = 0;
}

/// Voice branch: stop playback, drop any buffered samples and put the audio route back on the BK4829s.
#[cfg(feature = "voice")]
#[inline(never)]
fn voice_stop(playing: &mut bool) {
    crate::voice::clear_rx();
    if *playing {
        audio::play_stop();
        *playing = false;
    }
    if crate::voice::route_active() {
        crate::voice::route_hw(false);
    }
}

/// Voice branch: one DAC half while M17 voice plays: refill from the PCM ring, or write the two silent tail
/// halves once EOS drained the ring and then stop.
#[cfg(feature = "voice")]
#[inline(never)]
fn voice_dac(playing: &mut bool, tail: &mut u8, half: usize) {
    if !*playing {
        return;
    }
    if *tail > 0 {
        voice_silence_half(half);
        *tail -= 1;
        if *tail == 0 {
            voice_stop(playing);
        }
        return;
    }
    voice_fill_half(half);
    if !crate::voice::wanted() {
        *tail = 2;
    }
}

#[embassy_executor::task]
pub async fn task() {
    // The slot lives in this task's future, which is a static: one decoder's memory, whichever is running.
    let mut slot = Decoder::Off;
    let mut dec = Decim::new();
    // The board-coupling equaliser for the 4FSK decoders (DMR and M17; see `ferrite_core::audio::RxEq`).
    let mut rxeq = RxEq::new();
    // M17-1: the low-IF front end (route 4), used instead of `dec` while the Radio task confirms the low-IF tune
    // and route. `if_gen` tracks the Radio task's retune generation, so a new tune restarts the demod and equaliser.
    let mut ifd = IfDemod::new();
    let mut if_on = false;
    let mut if_gen = 0u32;
    let mut capturing = false;
    // What each side asks for, and what runs (DEC-18).
    let (mut aprs, mut running) = (DecoderKind::Off, DecoderKind::Off);
    // SSTV-1, ACARS-11: the SSTV or ACARS screen has the slot while it's open
    let (mut sstv, mut acars) = (false, false);
    // LINK-13.4: receive audio for the PC, coded from the same samples the decoder gets (the `AUDIO` mode: 0 none, 1
    // µ-law, 2 or 3 the bench's raw stream, LINK-13.9). LINK-13.8: the listening stream's gain is its own, ahead of its
    // coder only (the decoders take the samples as they are).
    let mut listen = 0u8;
    let mut stream = Stream::Off;
    let mut peak = 0i32;
    // APRS-56: the audio's peak over the last 64-128 ms (two 32-half buckets), a missed packet's level
    let mut lvl = (0u16, 0u16);
    let mut halves = 0u32;
    // TERM-44 (decision 315): the bench's receive level meter, on ADC1's 48 kHz samples ahead of `dec`
    let mut meter_on = false;
    #[cfg(feature = "bench")]
    let mut meter: Option<ferrite_core::rxmeter::Meter> = None;
    // PWR-26.9: the APRS slot's squelch (the Radio task's), and the halves left of the capture's tail once it shut
    let (mut sq, mut tail) = (false, 0u32);
    let mut sq_at: Option<embassy_time::Instant> = None;
    let mut heard = false; // APRS-56.4: the demodulator's carrier detect at the last block
    let mut since_cap: Option<u32> = None; // APRS-56.4: decoder samples since the capture began, until data is heard
    // Voice branch: M17 voice playback on DAC1, its two silent tail halves, and the M17 slot's squelch open.
    #[cfg(feature = "voice")]
    let (mut voice_playing, mut voice_tail, mut voice_open) = (false, 0u8, false);
    loop {
        #[cfg(feature = "voice")]
        voice_start(&mut voice_playing, &mut voice_tail).await;
        // TERM-33's signal only in a `tx` bench build: the others never wait on it, nor carry its generators.
        #[cfg(all(feature = "tx", feature = "bench"))]
        let test = TXTEST.wait();
        #[cfg(not(all(feature = "tx", feature = "bench")))]
        let test = core::future::pending::<Option<core::convert::Infallible>>();
        // APRS-56.7: while capturing, a half or, after CAPTURE_DEAD_MS without one, None (the capture is dead)
        let half = async {
            let adc = async {
                if !capturing {
                    return Some(audio::ADC_HALF.wait().await);
                }
                match select(audio::ADC_HALF.wait(), embassy_time::Timer::after_millis(CAPTURE_DEAD_MS)).await {
                    Either::First(h) => Some(h),
                    Either::Second(()) => None,
                }
            };
            // Voice branch: while M17 voice plays, a DAC half is an event too (bit 7 marks it); the ADC capture
            // and the decoder keep running on their 8 ms halves alongside.
            #[cfg(feature = "voice")]
            if voice_playing {
                return match select(adc, audio::DAC_HALF.wait()).await {
                    Either::First(h) => h,
                    Either::Second(h) => Some(h | 0x80),
                };
            }
            adc.await
        };
        let digi_tx = async {
            #[cfg(feature = "tx")]
            {
                DIGI_TX.wait().await
            }
            #[cfg(not(feature = "tx"))]
            {
                core::future::pending::<core::convert::Infallible>().await
            }
        };
        match select4(DSP.receive(), half, select3(AFSK_TX.wait(), SSTV_TX.wait(), digi_tx), test).await {
            Either4::First(DspCmd::SstvForce(vis)) => slot.sstv_force(vis, sstv_found),
            Either4::First(cmd @ (DspCmd::Decoder(_) | DspCmd::Audio(_) | DspCmd::Meter(_) | DspCmd::Squelch(_) | DspCmd::Sstv(_) | DspCmd::Acars(_) | DspCmd::VoiceSquelch(_))) => {
                match cmd {
                    DspCmd::Sstv(on) => sstv = on,
                    DspCmd::Acars(on) => acars = on,
                    DspCmd::Decoder(k) => aprs = k,
                    DspCmd::VoiceSquelch(open) => {
                        let _ = open;
                        #[cfg(feature = "voice")]
                        {
                            voice_open = open;
                        }
                    }
                    DspCmd::Audio(mode) => {
                        if mode != listen {
                            stream.set(mode);
                            dec = decim(mode, running); // the raw stream takes the data path (decision 316)
                        }
                        listen = mode;
                    }
                    DspCmd::Meter(on) => {
                        meter_on = on && cfg!(feature = "bench");
                        #[cfg(feature = "bench")]
                        {
                            meter = on.then_some(ferrite_core::rxmeter::FRESH);
                        }
                    }
                    DspCmd::Squelch(open) => {
                        if sq && !open {
                            tail = ferrite_core::msg::SQ_TAIL_MS / HALF_MS;
                        }
                        if open && !sq {
                            sq_at = Some(embassy_time::Instant::now());
                        }
                        sq = open;
                    }
                    _ => {}
                }
                let kind = aprs; // DEC-18: AFSK or nothing (DEC-23: the pager is the Radio task's, on the chip's modem)
                // SSTV-1: SSTV's decoder in the slot while its screen is open; the others back after
                // (`running` says Off meanwhile, so the decoder wanted is made again when SSTV lets go)
                // (`Decoder::set`: never built here, or this poll's frame holds a whole decoder)
                // ACARS-11: likewise ACARS's (SSTV first: the two screens are never open together)
                let claim = if sstv { Claim::Sstv } else if acars { Claim::Acars } else { Claim::None };
                if claim != slot.claim() {
                    slot.set(claim, DecoderKind::Off);
                    running = DecoderKind::Off;
                    rxeq.reset();
                }
                if claim == Claim::None && kind != running {
                    running = kind;
                    slot.set(Claim::None, kind);
                    rxeq.reset();
                }
                // M17-1, DMR-1: a 4FSK decoder has the slot, so the Radio task's receive tick opens the data route
                // on the chip feeding ADC1 (`Radio::data_af`), and the next capture takes the wide decimator.
                DATA_RX.store(claim == Claim::None && running.data(), Relaxed);
                // M17-1: M17 asks the Radio task for route 4 at an 8 kHz low IF; DMR keeps route 9.
                M17_IF_WANT.store(claim == Claim::None && running == DecoderKind::M17, Relaxed);
                // Voice branch: M17 and DMR voice run only while their decoder owns the slot and the active
                // slot's squelch is open; any other state stops playback and releases the audio route.
                #[cfg(feature = "voice")]
                {
                    let on = claim == Claim::None && matches!(running, DecoderKind::M17 | DecoderKind::Dmr) && voice_open;
                    if !on && voice_playing {
                        voice_stop(&mut voice_playing);
                    }
                    crate::voice::set_enabled(on);
                }
                // PWR-26.9: AFSK only while the APRS slot's squelch is open, and its tail; the pager decoder always
                let want = claim != Claim::None || kind != DecoderKind::Off && (kind != DecoderKind::Afsk || sq || tail != 0) || listen != 0 || meter_on;
                if want && !capturing {
                    clock::for_audio().await; // PWR-26.4: the speed first, never under a running capture
                    adc::init();
                    dec = decim(listen, running);
                    rxeq.reset();
                    if_on = false; // a new capture starts its IF demodulator clean if M17's IF path is up
                    audio::capture_start();
                    if running == DecoderKind::Afsk {
                        CAPTURES.fetch_add(1, Relaxed);
                        since_cap = Some(0);
                    }
                    // PWR-26.9.1: how long after the squelch opened the capture started (the readback's `decode` line),
                    // to check it lands well inside a packet's TX delay
                    if let Some(at) = sq_at.take() {
                        let ms = at.elapsed().as_millis() as u32;
                        CAPTURE_MS.store(ms, Relaxed);
                        CAPTURE_MAX_MS.fetch_max(ms, Relaxed);
                    }
                } else if !want && capturing {
                    audio::capture_stop();
                }
                capturing = want;
            }
            Either4::First(DspCmd::Beep { .. }) => {} // beeps are the BK4829's (SND-11)
            Either4::Second(None) => {
                // APRS-56.7: running with no samples: started again from scratch, and counted
                #[cfg(feature = "voice")]
                if voice_playing {
                    voice_stop(&mut voice_playing);
                }
                audio::capture_stop();
                adc::init();
                rxeq.reset();
                if_on = false;
                audio::capture_start();
                CAPTURE_RESTARTS.fetch_add(1, Relaxed);
            }
            Either4::Second(Some(h)) => {
                // Voice branch: bit 7 marks a DAC half to refill from the M17 voice PCM ring.
                #[cfg(feature = "voice")]
                if h & 0x80 != 0 {
                    voice_dac(&mut voice_playing, &mut voice_tail, (h & 0x7F) as usize);
                    continue;
                }
                let half = h;
                // APRS-56.4: the half's wake and work times, bench builds only (decision 363)
                #[cfg(feature = "bench")]
                let (t0, mhz) = (crate::hal::time::cycles(), crate::hal::clock::mhz().max(1));
                #[cfg(feature = "bench")]
                WAKE_MAX_US.fetch_max(t0.wrapping_sub(crate::hal::audio::ADC_AT.load(Relaxed)) / mhz, Relaxed);
                // PWR-26.4: a capture that started at 24 MHz (the governor didn't answer in time) gets the build's
                // speed: stopped, the speed asked for, started again; looked at every 10 s.
                halves = halves.wrapping_add(1);
                // PWR-26.9: the squelch shut and its tail done: AFSK's capture stops (the build's speed may go)
                if tail != 0 {
                    tail -= 1;
                    if tail == 0 && !sq && running == DecoderKind::Afsk && listen == 0 && !meter_on {
                        audio::capture_stop();
                        capturing = false;
                        continue;
                    }
                }
                if halves.is_multiple_of(RECHECK_HALVES) && clock::is_low() && clock::AUDIO_RAISES.load(Relaxed) {
                    audio::capture_stop();
                    clock::for_audio().await;
                    dec = decim(listen, running);
                    if_on = false;
                    audio::capture_start();
                    continue;
                }
                // M17-1: use the low-IF front end only when the M17 decoder owns the slot and the Radio task has
                // confirmed the low-IF tune and route 4. A route/tune generation change resets both the demod and
                // the coupling equaliser; any other decoder keeps the original `Decim` path untouched.
                let if_ready = running == DecoderKind::M17 && crate::tasks::dsp::M17_IF_READY.load(Relaxed);
                let gen = crate::tasks::dsp::M17_IF_GEN.load(Relaxed);
                if if_ready != if_on || (if_ready && gen != if_gen) {
                    ifd.reset();
                    rxeq.reset();
                    if if_ready != if_on {
                        dec = decim(listen, running);
                    }
                    if_on = if_ready;
                    if_gen = gen;
                }
                let base = half as usize * BLOCK_IN;
                let mut out = [0i16; BLOCK_OUT];
                let mut n = 0;
                let mut clips = 0;
                if if_on {
                    for s in &audio::ADC_BUF[base..base + BLOCK_IN] {
                        let s = s.load(Relaxed);
                        clips += ferrite_core::rxlevel::at_rail(s) as u32; // TERM-32.1
                        ifd.push(s, |x| {
                            if n < BLOCK_OUT {
                                out[n] = x;
                                n += 1;
                            }
                        });
                    }
                } else {
                    for s in &audio::ADC_BUF[base..base + BLOCK_IN] {
                        let s = s.load(Relaxed);
                        clips += ferrite_core::rxlevel::at_rail(s) as u32; // TERM-32.1
                        dec.push(s, |x| {
                            if n < BLOCK_OUT {
                                out[n] = x;
                                n += 1;
                            }
                        });
                    }
                }
                #[cfg(feature = "bench")]
                if let Some(m) = &mut meter {
                    meter_half(m, base);
                }
                if clips != 0 {
                    AUDIO_CLIPS.fetch_add(clips, Relaxed);
                }
                peak = out[..n].iter().fold(peak, |p, &x| p.max((x as i32).abs()));
                lvl.0 = out[..n].iter().fold(lvl.0, |p, &x| p.max(x.unsigned_abs()));
                if halves.is_multiple_of(LVL_HALVES) {
                    lvl = (0, lvl.0);
                }
                if halves.is_multiple_of(PEAK_HALVES) {
                    AUDIO_PEAK.store(peak as u32, Relaxed);
                    peak = 0;
                }
                match &mut stream {
                    Stream::Off => {}
                    Stream::Listen { pack, sender, agc } => {
                        // LINK-13.8: scaled for the PC only, held while nothing is heard
                        let open = ferrite_core::rxaudio::unpack_source(crate::chan::AUDIO_SRC.load(Relaxed)).1 & ferrite_core::rxaudio::SQ_OPEN != 0;
                        let mut y = out;
                        // the AGC's steps are per 2 ms chunk (its release rate), whatever the half
                        for c in y[..n].chunks_mut(ferrite_core::rxlevel::CHUNK) {
                            agc.chunk(c, open);
                        }
                        AUDIO_GAIN.store(agc.gain() as u32, Relaxed);
                        let mut made = false;
                        for &x in &y[..n] {
                            pack.push(x, |b| {
                                AUDIO_MADE.fetch_add(1, Relaxed);
                                sender.block(b);
                                made = true;
                            });
                        }
                        if !made {
                            sender.drain(false); // decision 331: blocks left waiting go as soon as there's room
                        }
                    }
                    // LINK-13.9: the decoders' samples as they are (no gain)
                    #[cfg(feature = "bench")]
                    Stream::Raw(r) => r.chunk(&out[..n]),
                }
                // The 4FSK decoders take the board-coupling-equalised samples (the PC streams stay as heard).
                // The M17 low-IF path carries the signal at 8 kHz before the software mixer, well above the
                // board coupling's ~450/300 Hz high-pass: the IF is flat there, and running the coupling
                // equaliser on the software-demodulated baseband would boost its lows by ~30 dB and destroy it.
                if running.data() && !if_on {
                    rxeq.apply(&mut out[..n]);
                }
                feed(&mut slot, &out[..n], lvl.0.max(lvl.1), &mut heard, &mut since_cap);
                #[cfg(feature = "bench")]
                WORK_MAX_US.fetch_max(crate::hal::time::cycles().wrapping_sub(t0) / mhz, Relaxed);
            }
            Either4::Fourth(None) => {} // a stop with nothing playing
            #[cfg(not(all(feature = "tx", feature = "bench")))]
            Either4::Fourth(Some(never)) => match never {},
            #[cfg(all(feature = "tx", feature = "bench"))]
            Either4::Fourth(Some((g, eq))) => {
                #[cfg(feature = "voice")]
                if voice_playing {
                    voice_stop(&mut voice_playing);
                }
                if capturing {
                    audio::capture_stop();
                }
                play_test(g, eq).await;
                if capturing {
                    clock::for_audio().await;
                    dec = decim(listen, running);
                    if_on = false;
                    audio::capture_start();
                }
            }
            Either4::Third(Either3::Second(send)) => {
                // SSTV-5: the picture out of DAC1; the capture (SSTV's own, on its screen) back after
                #[cfg(feature = "voice")]
                if voice_playing {
                    voice_stop(&mut voice_playing);
                }
                if capturing {
                    audio::capture_stop();
                }
                let whole = OwnFrame(play_sstv(send)).await; // ferrite#471: its locals off this frame
                if capturing {
                    clock::for_audio().await;
                    adc::init();
                    dec = decim(listen, running);
                    if_on = false;
                    audio::capture_start();
                }
                SSTV_DONE.signal(whole);
                crate::chan::TERM_WAKE.signal(());
            }
            Either4::Third(Either3::First(frame)) => {
                #[cfg(feature = "voice")]
                if voice_playing {
                    voice_stop(&mut voice_playing);
                }
                if capturing {
                    audio::capture_stop();
                }
                OwnFrame(play(&frame)).await; // ferrite#471: the burst's encoding off this frame
                // PWR-26.9.1: a digipeater's copy comes back before the squelch's open reaches here (Alex, Nov 4,
                // clear: the speaker broke squelch on the echo, nothing framed): capture now, whatever the squelch.
                if running == DecoderKind::Afsk {
                    tail = tail.max(ferrite_core::msg::AFTER_TX_MS / HALF_MS);
                }
                let want = capturing || running == DecoderKind::Afsk;
                if want {
                    clock::for_audio().await;
                    if !capturing {
                        adc::init();
                    }
                    dec = decim(listen, running);
                    if_on = false;
                    audio::capture_start();
                }
                capturing = want;
                AFSK_DONE.signal(true);
                crate::chan::TERM_WAKE.signal(()); // the UI task's APRS unkeys now, not at its next 20 ms pass
            }
            #[cfg(not(feature = "tx"))]
            Either4::Third(Either3::Third(never)) => match never {},
            #[cfg(feature = "tx")]
            Either4::Third(Either3::Third(gen)) => {
                #[cfg(feature = "voice")]
                if voice_playing {
                    voice_stop(&mut voice_playing);
                }
                if capturing {
                    audio::capture_stop();
                }
                // M17-1, DMR-1: the digital transmission out of DAC1; the capture (never with a key-up) back
                // after it. The Radio task unkeys when DIGI_DONE says it is out.
                #[cfg(feature = "voice")]
                let done = OwnFrame(play_digi_voice(gen)).await;
                #[cfg(not(feature = "voice"))]
                let done = OwnFrame(play_digi(gen)).await;
                if capturing {
                    clock::for_audio().await;
                    adc::init();
                    dec = decim(listen, running);
                    if_on = false;
                    audio::capture_start();
                }
                DIGI_DONE.signal(done);
                crate::chan::TERM_WAKE.signal(());
            }
        }
    }
}

/// ferrite#471 (as the UI task's SBAR-23 wrapper): a future polled from a function never inlined, so its locals (a
/// burst's encoding, a picture's rows) live in that frame while it plays, not in the task's poll frame on every block
/// of audio. Here, not shared with the UI task's, so it stays in the zero-wait flash with this task (memory.x).
struct OwnFrame<F>(F);

impl<F: core::future::Future> core::future::Future for OwnFrame<F> {
    type Output = F::Output;
    #[inline(never)]
    fn poll(self: core::pin::Pin<&mut Self>, cx: &mut core::task::Context<'_>) -> core::task::Poll<F::Output> {
        // SAFETY: a plain projection to the only field, which is never moved out of the pinned wrapper.
        unsafe { self.map_unchecked_mut(|s| &mut s.0) }.poll(cx)
    }
}

/// One frame out of DAC1: both halves filled, then each half refilled as it goes out; mid-scale after the last
/// sample, and stopped once that has played too.
async fn play(f: &Burst) {
    // The TX delay's flags first: the transmitter's key-up fits in them. FX.25 (APRS-45) when a frame alone asks
    // for it; KISS-14: a client's frames back to back.
    let cfg = afsk_tx_at(f.txdelay_10ms as u16 * 10, f.level);
    let mut enc = None;
    let mut m = uafsk::Modulator::from_bits(burst_bits(&f.b[..f.len as usize], f.fx25, &cfg, &mut enc), cfg);
    let fill = |half: usize, m: &mut uafsk::Modulator<TxBits>| -> bool {
        let mut more = true;
        for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
            let s = if more { m.next() } else { None };
            more &= s.is_some();
            d.store(to_dac(s.unwrap_or(0)), Relaxed);
        }
        more
    };
    let mut more = fill(0, &mut m) && fill(1, &mut m);
    clock::for_audio().await; // PWR-26.4
    audio::DAC_HALF.reset();
    audio::play_start();
    // After the modulator ends: one half of silence written, then wait for it to play.
    let mut tail = 2;
    while tail > 0 {
        let half = audio::DAC_HALF.wait().await as usize;
        if more {
            more = fill(half, &mut m);
        } else {
            fill(half, &mut m);
            tail -= 1;
        }
    }
    audio::play_stop();
}

/// SSTV-5: a picture to send, read from its slot a few rows ahead (the SPI flash, `part_read`: never inside the
/// sample loop) or drawn (the test card).
struct FlashPic {
    src: u8,
    call: [u8; 10],
    /// The stored picture's lines (SSTV-5.3: a shorter one repeats its last), and the rows skipped at the top
    /// (Robot 36's 240 from the middle of 256).
    lines: u16,
    skip: u16,
    rows: [[u8; ferrite_core::sstv::ROW_LEN]; 4],
    tag: [u16; 4],
}

impl FlashPic {
    fn new(s: &ferrite_core::sstv::Send, mode: &usstv::Mode) -> FlashPic {
        use ferrite_core::sstv::{slot_addr, Header, HEADER_LEN, LINES, TEST_CARD};
        let mut lines = LINES as u16;
        if s.src != TEST_CARD {
            let mut h = [0xFFu8; HEADER_LEN];
            lines = (crate::store::part_read(slot_addr(s.src), &mut h)).then(|| Header::decode(&h)).flatten().and_then(|h| h.lines).unwrap_or(LINES as u16).max(1);
        }
        // SSTV-5.3: the picture's own middle (a 256-line one sent in Robot 36 loses 8 at each end; a 240-line one none).
        let skip = lines.saturating_sub(mode.lines) / 2;
        FlashPic { src: s.src, call: s.call, lines, skip, rows: [[0x80; ferrite_core::sstv::ROW_LEN]; 4], tag: [u16::MAX; 4] }
    }

    fn row_of(&self, y: usize) -> u16 {
        ((y as u16).saturating_add(self.skip)).min(self.lines - 1)
    }

    /// The rows frame `f` and the next use, read now if they aren't here.
    fn prefetch(&mut self, mode: &usstv::Mode, f: u16) {
        if self.src == ferrite_core::sstv::TEST_CARD {
            return;
        }
        let used = |f: u16| -> core::ops::Range<u16> {
            let l = mode.lines_of(f);
            match mode.layout {
                usstv::mode::Layout::Robot if f.is_multiple_of(2) => f..(f + 2).min(mode.lines),
                usstv::mode::Layout::Robot => f - 1..f + 1,
                _ => l,
            }
        };
        let (a, b) = (used(f), used((f + 1).min(mode.frames - 1)));
        let want = a.start.min(b.start)..a.end.max(b.end);
        for y in want.clone() {
            let r = self.row_of(y as usize);
            if self.tag.contains(&r) {
                continue;
            }
            let Some(k) = (0..4).find(|&k| !want.clone().any(|w| self.row_of(w as usize) == self.tag[k])) else { return };
            if crate::store::part_read(ferrite_core::sstv::row_addr(self.src, r), &mut self.rows[k]) {
                self.tag[k] = r;
            }
        }
    }
}

impl usstv::Picture for FlashPic {
    fn rgb(&mut self, x: usize, y: usize) -> (u8, u8, u8) {
        if self.src == ferrite_core::sstv::TEST_CARD {
            return ferrite_core::sstv::test_card(x, self.row_of(y) as usize, &self.call);
        }
        let r = self.row_of(y);
        match self.tag.iter().position(|&t| t == r) {
            Some(k) => usstv::color::from565(u16::from_le_bytes([self.rows[k][2 * x], self.rows[k][2 * x + 1]])),
            None => (128, 128, 128), // not read in time: grey
        }
    }
}

/// SSTV-5: a picture out of DAC1, VIS first, until it ends or [`SSTV_STOP`]; true when all of it went.
async fn play_sstv(s: ferrite_core::sstv::Send) -> bool {
    let Some(mode) = usstv::Mode::by_vis(s.vis) else { return false };
    let mut pic = FlashPic::new(&s, mode);
    let mut e = usstv::Encoder::new(mode, ferrite_core::audio::DAC_HZ, s.amp);
    SSTV_STOP.store(false, Relaxed);
    SSTV_FRAME.store(0, Relaxed);
    pic.prefetch(mode, 0);
    let fill = |half: usize, e: &mut usstv::Encoder, pic: &mut FlashPic, more: bool| -> bool {
        let mut more = more;
        for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
            let x = if more { e.next(pic) } else { None };
            more &= x.is_some();
            d.store(to_dac(x.unwrap_or(0)), Relaxed);
        }
        more
    };
    let mut more = fill(0, &mut e, &mut pic, true);
    more = fill(1, &mut e, &mut pic, more);
    clock::for_audio().await; // PWR-26.4
    audio::DAC_HALF.reset();
    audio::play_start();
    let mut stopped = false;
    let mut tail = 2;
    while tail > 0 {
        let half = audio::DAC_HALF.wait().await as usize;
        if more && SSTV_STOP.load(Relaxed) {
            (more, stopped) = (false, true);
        }
        if more {
            pic.prefetch(mode, e.frame());
            SSTV_FRAME.store(e.frame() as u32, Relaxed);
        } else {
            tail -= 1;
        }
        more = fill(half, &mut e, &mut pic, more);
    }
    audio::play_stop();
    !stopped
}

/// M17-1, DMR-1: one digital transmission out of DAC1, a sample at a time: both halves filled, then each half
/// refilled as it goes out; mid-scale after the last sample, and stopped once two silent halves have played.
#[cfg(feature = "tx")]
async fn play_digi(mut g: ferrite_core::digitx::DigiGen) -> bool {
    let fill = |half: usize, g: &mut ferrite_core::digitx::DigiGen| -> bool {
        let mut more = true;
        for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
            let s = if more { g.next_sample() } else { None };
            more &= s.is_some();
            d.store(to_dac(s.unwrap_or(0)), Relaxed);
        }
        more
    };
    let mut more = fill(0, &mut g) && fill(1, &mut g);
    clock::for_audio().await; // PWR-26.4
    audio::DAC_HALF.reset();
    audio::play_start();
    let mut tail = 2;
    while tail > 0 {
        let half = audio::DAC_HALF.wait().await as usize;
        if more {
            more = fill(half, &mut g);
        } else {
            fill(half, &mut g);
            tail -= 1;
        }
    }
    audio::play_stop();
    true
}

/// M17 or DMR voice TX: DAC1 streams the generator's preamble, LSF/LC header, stream frames/bursts
/// and EoT/Terminator while the DSP task also handles the ADC's 8 ms halves (the idle
/// BK4829's microphone codec on PA2 -> [`crate::voice::mic_push`] at 8 kHz).
/// The generator's ring is refilled from the voice task's queue before each DAC
/// half; on abort (a cut) or once the EOT/terminator and two silent tail halves played,
/// capture and playback stop.
// Voice TX pre-equaliser: the DAC1 injection path is a first-order low-pass (TERM-33.15/16, ~168 Hz pole);
// y[n] = 8 (x[n] - p x[n-1]) with p = exp(-2*pi*168/48000) (32055/32768) is its inverse in shape (magnitude
// AND phase: the same response the 95-tap `txeq::EQ_TAPS` was designed to give, within a dB and with the same
// group delay), and it costs two operations a sample. The 95-tap (and even 32-tap) FIRs in this half-fill took
// too much of the DSP executor's 8 ms and starved the DMR encoder's 20 ms cadence: the radio hung at the
// key-up (restart after=hang, irq=dsp). The input is scaled 640/1024 so the inverse does not clip the DAC
// (worst |diff| x 8 = 8776 of 32767) and the vs-air deviation lands at DMR's +-1944 Hz.
#[cfg(all(feature = "tx", feature = "voice"))]
#[inline(never)]
fn voice_tx_fill(half: usize, g: &mut ferrite_core::digitx::DigiGen, prev: &mut i16) -> bool {
    match g {
        ferrite_core::digitx::DigiGen::M17Voice(m) => crate::voice::feed_gen(m),
        ferrite_core::digitx::DigiGen::DmrVoice(d) => crate::voice::feed_dmr_gen(d),
        _ => {}
    }
    let mut more = true;
    // M17's eye measured on the B210 (23 dic): outer levels +-3326 Hz with the DMR scale 640/1024,
    // 1.39x the nominal +-2400 Hz; 640*2400/3326 = 462 brings the deviation to the M17 spec while
    // leaving the DMR scale and its calibrated eye untouched.
    let scale = if matches!(g, ferrite_core::digitx::DigiGen::M17Voice(_)) { 462 } else { 640 };
    for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
        let s = if more { g.next_sample() } else { None };
        more &= s.is_some();
        let x = ((s.unwrap_or(0) as i32 * scale) >> 10) as i16;
        let diff = x as i32 - (((*prev as i32) * 32055) >> 15);
        *prev = x;
        let y = (diff * 8).clamp(-32767, 32767) as i16;
        d.store(to_dac(y), Relaxed);
    }
    more
}

#[cfg(all(feature = "tx", feature = "voice"))]
#[inline(never)]
fn voice_tx_mic_half(dec: &mut ferrite_core::voice::MicDecim, half: usize) {
    let mut out = [0i16; BLOCK_IN / ferrite_core::voice::MIC_DECIM];
    let mut n = 0usize;
    let base = half * BLOCK_IN;
    for s in &audio::ADC_BUF[base..base + BLOCK_IN] {
        dec.push(s.load(Relaxed), |x| {
            if n < out.len() {
                out[n] = x;
                n += 1;
            }
        });
    }
    crate::voice::mic_push(&out[..n]);
}

#[cfg(all(feature = "tx", feature = "voice"))]
async fn play_voice_tx(g: &mut ferrite_core::digitx::DigiGen) {
    use embassy_futures::select::{select3, Either3};
    use embassy_time::{Duration, Instant, Timer};
    let mut mic = ferrite_core::voice::MicDecim::new();
    let mut prev = 0i16;
    clock::for_audio().await; // PWR-26.4
    adc::init();
    audio::ADC_HALF.reset();
    audio::DAC_HALF.reset();
    audio::capture_start();
    // Lead-in: start DAC1 now with silence (PC12 high, mid-scale) while the
    // microphone path fills the PCM ring/encoder queue and the switch/coupling
    // transient decays (the carrier frequency was measured moving ~100 Hz over
    // the first 100 ms after play_start; preamble and LC header must not go out
    // during that: the header's FEC failed on air).  Both ADC and DAC halves are
    // served so mic_push/voice task run; abort (cut, timeout) ends the lead-in.
    voice_silence_half(0);
    voice_silence_half(1);
    audio::DAC_HALF.reset();
    audio::play_start();
    let lead_end = Instant::now() + Duration::from_millis(250);
    let mut aborted = false;
    loop {
        match select4(audio::DAC_HALF.wait(), audio::ADC_HALF.wait(), VOICE_TX_ABORT.wait(), Timer::at(lead_end)).await {
            Either4::First(h) => voice_silence_half(h as usize),
            Either4::Second(h) => voice_tx_mic_half(&mut mic, h as usize),
            Either4::Third(()) => {
                aborted = true;
                break;
            }
            Either4::Fourth(()) => break,
        }
    }
    if !aborted {
        // Wait for the next free DAC half so the preamble starts there cleanly
        // (the other half is still the lead-in silence).
        let mut start_half = None;
        while start_half.is_none() && !aborted {
            match select3(audio::DAC_HALF.wait(), audio::ADC_HALF.wait(), VOICE_TX_ABORT.wait()).await {
                Either3::First(h) => start_half = Some(h as usize),
                Either3::Second(h) => voice_tx_mic_half(&mut mic, h as usize),
                Either3::Third(()) => aborted = true,
            }
        }
        if let Some(h0) = start_half {
            let mut more = voice_tx_fill(h0, g, &mut prev);
            let mut tail = 2u8;
            while tail > 0 && !aborted {
                match select3(audio::DAC_HALF.wait(), audio::ADC_HALF.wait(), VOICE_TX_ABORT.wait()).await {
                    Either3::First(h) => {
                        if more {
                            more = voice_tx_fill(h as usize, g, &mut prev);
                        } else {
                            voice_silence_half(h as usize);
                            tail -= 1;
                        }
                    }
                    Either3::Second(h) => voice_tx_mic_half(&mut mic, h as usize),
                    Either3::Third(()) => aborted = true,
                }
            }
        }
    }
    audio::capture_stop();
    audio::play_stop();
}

/// The digital generator dispatcher for the DSP task (`voice` build): an M17
/// or DMR voice stream needs PA2 capturing the idle BK4829's mic codec alongside
/// DAC1; the data generators keep their own path.
#[cfg(all(feature = "tx", feature = "voice"))]
#[inline(never)]
async fn play_digi_voice(mut gen: ferrite_core::digitx::DigiGen) -> bool {
    let voice = matches!(
        &gen,
        ferrite_core::digitx::DigiGen::M17Voice(_) | ferrite_core::digitx::DigiGen::DmrVoice(_)
    );
    if voice {
        clock::for_audio().await; // PWR-26.4
        play_voice_tx(&mut gen).await;
        true
    } else {
        play_digi(gen).await
    }
}

/// TERM-33, TERM-34: the test signal out of DAC1 until [`TXTEST`] says stop (None); a new generator (Some) takes
/// over from the next half filled, DAC1 still running (the suite's steps). Each generator loops or ends in silence
/// by itself. Then a half of silence, and stopped once that has played. TERM-33.16: the samples through the
/// equaliser asked for (its 380-byte delay line lives here, in the DSP task's future: bench builds only).
#[cfg(all(feature = "tx", feature = "bench"))]
async fn play_test(mut g: ferrite_core::txtest::Gen, eq: ferrite_core::txeq::Eq) {
    use ferrite_core::txeq::Fir;
    let mut fir = Fir::new(eq);
    let fill = |half: usize, g: Option<&mut ferrite_core::txtest::Gen>, fir: &mut Fir| match g {
        Some(g) => {
            for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
                d.store(to_dac(fir.run(g.sample())), Relaxed);
            }
        }
        None => {
            for d in &audio::DAC_BUF[half * BLOCK_DAC..(half + 1) * BLOCK_DAC] {
                d.store(to_dac(0), Relaxed);
            }
        }
    };
    fill(0, Some(&mut g), &mut fir);
    fill(1, Some(&mut g), &mut fir);
    clock::for_audio().await; // PWR-26.4
    audio::DAC_HALF.reset();
    audio::play_start();
    loop {
        use embassy_futures::select::{select, Either};
        match select(audio::DAC_HALF.wait(), TXTEST.wait()).await {
            Either::First(half) => fill(half as usize, Some(&mut g), &mut fir),
            Either::Second(Some((next, e))) => {
                g = next;
                if e != fir.eq() {
                    fir = Fir::new(e);
                }
            }
            Either::Second(None) => break,
        }
    }
    // Both halves silent, so whichever plays next is mid-scale; then off.
    for _ in 0..2 {
        let half = audio::DAC_HALF.wait().await as usize;
        fill(half, None, &mut fir);
    }
    audio::play_stop();
}
