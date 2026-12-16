//! M17-1, DMR-1: the digital-mode transmitters. [`M17Gen`] turns a short message into a complete M17 transmission
//! (preamble, link set-up frames with the message in META, a packet SMS, and the end-of-transmission marker) and
//! [`DmrGen`] into the outbound slots of a DMR UDT short message; both modulate the symbols with [`u4fsk`] at
//! 48 kHz, one sample at a time, and allocate nothing.
//!
//! The generators return *DAC samples*: the signal is negated, as the DAC-to-air chain inverts (the same inversion
//! the existing transmit tests calibrate). A radio discriminator therefore hears the polarity the protocols
//! specify (+3 symbol = +2400 Hz for M17, +1944 Hz for DMR). The outer-symbol amplitude is calibrated from the
//! bench measurement in `txtest`: [`M17_TX_AMP`] (4920, +-2400 Hz in the `data` TX audio set-up), and
//! [`DMR_TX_AMP`] (4920 × 1944 / 2400, the same chain's DMR deviation).
//!
//! M17 transmission layout (M17 spec Part I §1.4, Table 1.2):
//! - 192 symbols of alternating +3, -3 (40 ms preamble, §1.4.1), ending -3 so the first +3 of the sync burst
//!   crosses zero;
//! - one LSF frame per META block of the text (`um17::sms::meta_block`), each with the LSF sync burst 0x55F7;
//! - the same text as an SMS packet (`um17::sms::packet`), its frames with the packet sync burst 0x75FF;
//! - 192 symbols of the repeating 0x555D EoT pattern (+3,+3,+3,+3,+3,+3,-3,+3, §1.4.5).
//!
//! DMR transmission layout (ETSI TS 102 361-1 §4.2.2, §6.2, §9.2.13): the UDT message's header and data blocks,
//! each in a data burst (BPTC(196,96), CRC checked) with the data sync, slot type carrying the colour code and
//! the CACH announcing the timeslot; the slots go out as outbound slots (24-bit CACH + 264-bit burst, 30 ms each)
//! after the alternating preamble the receiver's timing loop pulls in on.

use crate::msg::DigiCfg;
use u4fsk::{DibitMap, Modulator, TxConfig};

/// DAC1's rate for the 4FSK transmitters: 10 samples per symbol at 4800 symbols/s.
pub const RATE_HZ: u32 = 48_000;
/// M17's outer-symbol (+-3) sample amplitude for +-2400 Hz in the `data` TX audio set-up: `txtest::FSK_AMP`,
/// measured on the bench (4920). Kept here so the user build does not carry the bench test module.
pub const M17_TX_AMP: i16 = 4_920;
/// DMR's outer-symbol (+-3) amplitude for +-1944 Hz: [`M17_TX_AMP`] × 1944 / 2400, integer arithmetic (3985);
/// the inner symbols (+-1) come out at a third of it (about +-648 Hz).
pub const DMR_TX_AMP: i16 = (M17_TX_AMP as i32 * 1_944 / 2_400) as i16;
/// M17's preamble: 192 alternating outer symbols, 40 ms (M17 spec Part I §1.4.1).
pub const M17_PREAMBLE_SYMBOLS: usize = 192;
/// M17's end-of-transmission marker: 192 symbols of the repeating 0x555D pattern (§1.4.5).
pub const M17_EOT_SYMBOLS: usize = 192;
/// One period of the EoT pattern, 0x555D as M17 symbols (+3,+3,+3,+3,+3,+3,-3,+3).
pub static M17_EOT_PATTERN: [i8; 8] = [3, 3, 3, 3, 3, 3, -3, 3];
/// DMR preamble symbols before the first slot: 576 alternating outer symbols, 120 ms. The 192 of 40 ms
/// (as the RX tests used) left the u4fsk receiver's timing loop unlocked for the first header burst: the
/// header (the call's Link Control) was lost on air and with it the colour code, source and talkgroup.
pub const DMR_PREAMBLE_SYMBOLS: usize = 576;
/// Dibits (symbols) in one DMR burst: 264 bits / 2.
pub const DMR_BURST_SYMBOLS: usize = 132;
/// Dibits (symbols) in one DMR outbound slot (CACH + burst): 288 bits / 2.
pub const DMR_SLOT_SYMBOLS: usize = 144;
/// Symbols in one 60 ms same-timeslot TDMA frame: 144 dibits per 30 ms slot, two slots per frame.
pub const DMR_VOICE_FRAME_SYMBOLS: usize = 288;
/// Silence/guard symbols after a mobile station's 132-symbol voice or data burst in its 60 ms slot cadence.
pub const DMR_VOICE_GUARD_SYMBOLS: usize = DMR_VOICE_FRAME_SYMBOLS - DMR_BURST_SYMBOLS;
/// Bytes of one encoded DMR AMBE+2 frame (72 channel bits, FEC included, MSB first).
pub const DMR_VOICE_FRAME_BYTES: usize = 9;
/// AMBE+2 frames in one DMR voice burst: the 216 vocoder bits, three 72-bit frames.
pub const DMR_VOICE_FRAMES_PER_BURST: usize = udmr::lc::VOCODER_BURST_BYTES / DMR_VOICE_FRAME_BYTES;
/// Frames the streaming DMR voice generator's ring holds: two whole voice superframes (36 frames).
pub const DMR_VOICE_RING: usize = 2 * udmr::lc::FRAMES_PER_SUPERFRAME;
/// Bytes in one outbound slot: 36.
const DMR_SLOT_BYTES: usize = 36;
/// Bytes in one 264-bit burst: 33.
const DMR_BURST_BYTES: usize = udmr::BURST_BYTES;
/// Most UDT blocks: header + 3 data blocks (udmr::shortdata::MAX_BLOCKS + 1).
const DMR_MAX_SLOTS: usize = 4;
/// Most M17 frames this generator makes: 4 LSF (META blocks) + up to 3 packet frames for a 52-character message.
const M17_MAX_FRAMES: usize = 8;
/// Bytes in one M17 frame: 16-bit sync burst and 368-bit payload, 48 bytes.
const M17_FRAME_BYTES: usize = 48;
/// Bits per M17 frame: 384.
const M17_FRAME_BITS: u16 = 384;

/// The modulator's sample FIFO: a symbol's worth of samples, or the flush tail (60 samples at DMR's span 6).
struct ModOut {
    m: Modulator,
    buf: [i16; 64],
    head: u8,
    len: u8,
    tail_done: bool,
}

impl ModOut {
    fn new(cfg: TxConfig) -> Self {
        ModOut { m: Modulator::new(cfg), buf: [0; 64], head: 0, len: 0, tail_done: false }
    }

    /// The next raw modulator sample, with the DAC-to-air inversion applied.
    fn take(&mut self) -> Option<i16> {
        if self.head >= self.len {
            return None;
        }
        let v = self.buf[self.head as usize];
        self.head += 1;
        Some(v.saturating_neg())
    }

    fn push_symbol(&mut self, s: i8) {
        let mut tmp = [0i16; 10];
        let n = self.m.push_symbol(s, &mut tmp);
        self.buf[..n].copy_from_slice(&tmp[..n]);
        (self.head, self.len) = (0, n as u8);
    }

    fn flush(&mut self) {
        let n = self.m.flush(&mut self.buf);
        (self.head, self.len) = (0, n as u8);
        self.tail_done = true;
    }
}

/// The next symbol of a transmission, or None once its marker is done.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Preamble,
    Frames,
    Eot,
    Done,
}

fn frame_bit(f: &[u8; M17_FRAME_BYTES], at: u16) -> u8 {
    (f[(at / 8) as usize] >> (7 - (at % 8) as u8)) & 1
}

/// M17 transmitter for one short message. [`M17Gen::new`] encodes the META blocks and the packet frames;
/// [`M17Gen::next_sample`] yields DAC1 samples until the EoT and the modulator's tail are out.
pub struct M17Gen {
    frames: [[u8; M17_FRAME_BYTES]; M17_MAX_FRAMES],
    nframes: u8,
    frame: u8,
    bit: u16,
    stage: Stage,
    idx: u16,
    out: ModOut,
}

impl M17Gen {
    /// A transmission of `text` from `src` to `dst` (M17 addresses as text, e.g. "AB1CD" and "M17-M17 C").
    /// `None` for a text that does not fit an M17 SMS (empty, longer than 52 bytes, or not encodable as META
    /// blocks) or an address outside the M17 alphabet.
    pub fn new(text: &str, src: &str, dst: &str) -> Option<Self> {
        let src = um17::address::encode(src).ok()?;
        let dst = um17::address::encode(dst).ok()?;
        Self::with_addrs(text, &src, &dst)
    }

    /// As [`M17Gen::new`], with the 48-bit source and destination addresses already encoded.
    pub fn with_addrs(text: &str, src: &[u8; 6], dst: &[u8; 6]) -> Option<Self> {
        if *src == [0; 6] || *dst == [0; 6] {
            return None; // the reserved zero address: no callsign set
        }
        let blocks = um17::sms::blocks(text)?;
        let mut frames = [[0u8; M17_FRAME_BYTES]; M17_MAX_FRAMES];
        let mut n = 0usize;
        let mut payload = [0u8; um17::PAYLOAD_BYTES];
        // The LSF frames: one per META block of the text, each with the LSF sync burst.
        for block in 0..blocks {
            if n >= M17_MAX_FRAMES {
                return None;
            }
            let meta = um17::sms::meta_block(block, blocks, text)?;
            let lsf = um17::Lsf { dst: *dst, src: *src, kind: um17::Type::packet(um17::Meta::Text), meta };
            lsf.encode(&mut payload);
            frames[n][..2].copy_from_slice(&um17::Sync::Lsf.to_bytes());
            frames[n][2..].copy_from_slice(&payload);
            n += 1;
        }
        // The same text as an SMS packet: its frames until the EOF frame.
        let mut pkt = [0u8; um17::sms::MAX_TEXT + 2];
        let len = um17::sms::packet(text, &mut pkt)?;
        let splitter = um17::packet::Splitter::new(&pkt[..len])?;
        for pf in splitter {
            if n >= M17_MAX_FRAMES {
                return None;
            }
            pf.encode(&mut payload);
            frames[n][..2].copy_from_slice(&um17::Sync::Packet.to_bytes());
            frames[n][2..].copy_from_slice(&payload);
            n += 1;
        }
        let cfg = TxConfig { amp: M17_TX_AMP, ..TxConfig::m17(RATE_HZ) };
        Some(M17Gen {
            frames,
            nframes: n as u8,
            frame: 0,
            bit: 0,
            stage: if n == 0 { Stage::Done } else { Stage::Preamble },
            idx: 0,
            out: ModOut::new(cfg),
        })
    }

    /// How many frames (LSF and packet) the transmission carries; for tests and diagnostics.
    pub fn frames(&self) -> u8 {
        self.nframes
    }

    /// The next symbol before modulation: preamble, the frames' sync and payload, then the EoT marker.
    fn next_symbol(&mut self) -> Option<i8> {
        loop {
            match self.stage {
                Stage::Preamble => {
                    if self.idx as usize >= M17_PREAMBLE_SYMBOLS {
                        self.stage = Stage::Frames;
                        self.idx = 0;
                        self.frame = 0;
                        self.bit = 0;
                        continue;
                    }
                    let s = if self.idx % 2 == 0 { 3 } else { -3 };
                    self.idx += 1;
                    return Some(s);
                }
                Stage::Frames => {
                    if self.frame >= self.nframes {
                        self.stage = Stage::Eot;
                        self.idx = 0;
                        continue;
                    }
                    let f = &self.frames[self.frame as usize];
                    let d = (frame_bit(f, self.bit) << 1) | frame_bit(f, self.bit + 1);
                    let s = DibitMap::M17.symbol(d);
                    self.bit += 2;
                    if self.bit >= M17_FRAME_BITS {
                        self.bit = 0;
                        self.frame += 1;
                    }
                    return Some(s);
                }
                Stage::Eot => {
                    if self.idx as usize >= M17_EOT_SYMBOLS {
                        self.stage = Stage::Done;
                        return None;
                    }
                    let s = M17_EOT_PATTERN[(self.idx as usize) % 8];
                    self.idx += 1;
                    return Some(s);
                }
                Stage::Done => return None,
            }
        }
    }

    /// The next DAC1 sample, or None once the whole transmission (modulator tail included) is out.
    pub fn next_sample(&mut self) -> Option<i16> {
        if let Some(s) = self.out.take() {
            return Some(s);
        }
        if let Some(sym) = self.next_symbol() {
            self.out.push_symbol(sym);
            return self.out.take();
        }
        if !self.out.tail_done {
            self.out.flush();
            return self.out.take();
        }
        None
    }
}

/// A DMR outbound transmission of one UDT short message (SMS). It carries the UDT header and data blocks in
/// outbound slots (CACH + data burst with the BS data sync), so a receiver reads the colour code from the Slot
/// Type and the timeslot from the CACH. `ts` is 1 or 2; any other value is taken as 1.
pub struct DmrGen {
    slots: [[u8; DMR_SLOT_BYTES]; DMR_MAX_SLOTS],
    nslots: u8,
    slot: u8,
    bit: u16,
    stage: Stage,
    idx: u16,
    out: ModOut,
}

impl DmrGen {
    /// A short message from `source` to `dest` (24-bit DMR IDs) with colour code `cc` and timeslot `ts` (1 or 2).
    /// `None` for an empty text, one longer than 34 octets of ISO 7-bit text, or an invalid UDT layout.
    pub fn new(text: &str, cc: u8, ts: u8, source: u32, dest: u32) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let msg = udmr::ShortData::with_text(dest & 0x00FF_FFFF, source & 0x00FF_FFFF, text).ok()?;
        let blocks = msg.blocks().ok()?;
        let nslots = msg.header.appended as usize + 1;
        if nslots > DMR_MAX_SLOTS || msg.header.appended as usize > udmr::shortdata::MAX_BLOCKS {
            return None;
        }
        let cach = udmr::Cach {
            access: udmr::AccessType::Idle,
            channel: if ts == 2 { udmr::TdmaChannel::Two } else { udmr::TdmaChannel::One },
            lcss: udmr::Lcss::Single,
            payload: 0,
        };
        let mut slots = [[0u8; DMR_SLOT_BYTES]; DMR_MAX_SLOTS];
        for (i, slot) in slots.iter_mut().take(nslots).enumerate() {
            let dt = if i == 0 { udmr::DataType::DataHeader } else { udmr::DataType::RateHalfData };
            let burst = udmr::Burst::data_pdu(blocks[i].raw(), &udmr::SlotType::new(cc, dt), udmr::Kind::BsData).ok()?;
            *slot = udmr::OutboundSlot::new(cach, burst).to_bytes();
        }
        let cfg = TxConfig { amp: DMR_TX_AMP, ..TxConfig::dmr(RATE_HZ) };
        Some(DmrGen {
            slots,
            nslots: nslots as u8,
            slot: 0,
            bit: 0,
            stage: Stage::Preamble,
            idx: 0,
            out: ModOut::new(cfg),
        })
    }

    /// Outbound slots in the transmission (header plus data blocks).
    pub fn slots(&self) -> u8 {
        self.nslots
    }

    /// The next symbol: preamble, the slots' CACH and burst bits, then silence.
    fn next_symbol(&mut self) -> Option<i8> {
        loop {
            match self.stage {
                Stage::Preamble => {
                    if self.idx as usize >= DMR_PREAMBLE_SYMBOLS {
                        self.stage = Stage::Frames;
                        self.idx = 0;
                        self.slot = 0;
                        self.bit = 0;
                        continue;
                    }
                    let s = if self.idx % 2 == 0 { 3 } else { -3 };
                    self.idx += 1;
                    return Some(s);
                }
                Stage::Frames => {
                    if self.slot >= self.nslots {
                        self.stage = Stage::Done;
                        return None;
                    }
                    let b = &self.slots[self.slot as usize];
                    let bit = |i: u16| -> u8 { (b[(i / 8) as usize] >> (7 - (i % 8) as u8)) & 1 };
                    let d = (bit(self.bit) << 1) | bit(self.bit + 1);
                    let s = DibitMap::DMR.symbol(d);
                    self.bit += 2;
                    if self.bit >= (DMR_SLOT_SYMBOLS * 2) as u16 {
                        self.bit = 0;
                        self.slot += 1;
                    }
                    return Some(s);
                }
                Stage::Eot | Stage::Done => return None,
            }
        }
    }

    /// The next DAC1 sample, or None once the slots and the modulator's tail are out.
    pub fn next_sample(&mut self) -> Option<i16> {
        if let Some(s) = self.out.take() {
            return Some(s);
        }
        if let Some(sym) = self.next_symbol() {
            self.out.push_symbol(sym);
            return self.out.take();
        }
        if !self.out.tail_done {
            self.out.flush();
            return self.out.take();
        }
        None
    }
}

/// The streaming DMR voice transmitter's stage.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DStage {
    /// The 192-symbol alternating preamble.
    Preamble,
    /// The voice bursts A..F, one every 60 ms, waiting for frames when the queue is empty.
    Voice,
    /// The Terminator with LC burst has been sent and its guard played; only the modulator tail remains.
    Done,
}

/// Mobile station DMR voice transmitter: a 192-symbol preamble, a Voice LC Header data burst, voice bursts
/// A..F (A with the MS voice sync, B..E with the embedded LC fragments and F with no LC fragment), and a final
/// Terminator with LC data burst. Each burst is 264 bits (132 symbols, no CACH on a mobile station's slot)
/// followed by 156 symbols of guard/silence, a 60 ms same-timeslot cadence.
///
/// The caller queues already-encoded 9-byte AMBE+2 frames (72 channel bits each, MSB first, as the uambe
/// encoder produces); three make one burst. `next_sample` returns DAC1 samples at 48 kHz through `u4fsk` with
/// [`DMR_TX_AMP`], holding mid-scale while the queue is empty and flushing the modulator tail after the terminator.
pub struct DmrVoiceGen {
    lc: udmr::LinkControl,
    cc: u8,
    ts: u8,
    header: [u8; DMR_BURST_BYTES],
    terminator: [u8; DMR_BURST_BYTES],
    embedded: [u8; udmr::lc::EMBEDDED_LC_BYTES],
    frames: [[u8; DMR_VOICE_FRAME_BYTES]; DMR_VOICE_RING],
    head: u8,
    len: u8,
    ending: bool,
    phase: u8,
    stage: DStage,
    idx: u16,
    burst: [u8; DMR_BURST_BYTES],
    bit: u16,
    emitting: bool,
    guard: u16,
    out: ModOut,
}

impl DmrVoiceGen {
    /// A voice transmission from `source` to `dest` (24-bit DMR IDs), group or unit-to-unit, with colour code
    /// `cc` and timeslot `ts` (1 or 2; a mobile station's burst carries no CACH, so the timeslot is configuration
    /// kept with the transmission, not on-air bits).
    pub fn new(source: u32, dest: u32, group: bool, cc: u8, ts: u8) -> Self {
        let cc = cc & 0x0F;
        let lc = if group {
            udmr::LinkControl::group(dest, source)
        } else {
            udmr::LinkControl::unit(dest, source)
        };
        let header = lc
            .header_burst(cc, udmr::Kind::MsData)
            .expect("fixed-size voice LC header burst");
        let terminator = lc
            .terminator()
            .terminator_burst(cc, udmr::Kind::MsData)
            .expect("fixed-size terminator burst");
        let embedded = udmr::lc::encode_embedded(&lc);
        let cfg = TxConfig { amp: DMR_TX_AMP, ..TxConfig::dmr(RATE_HZ) };
        DmrVoiceGen {
            lc,
            cc,
            ts: if ts == 2 { 2 } else { 1 },
            header: header.to_bytes(),
            terminator: terminator.to_bytes(),
            embedded: *embedded.raw(),
            frames: [[0; DMR_VOICE_FRAME_BYTES]; DMR_VOICE_RING],
            head: 0,
            len: 0,
            ending: false,
            phase: 0,
            stage: DStage::Preamble,
            idx: 0,
            burst: [0; DMR_BURST_BYTES],
            bit: 0,
            emitting: false,
            guard: 0,
            out: ModOut::new(cfg),
        }
    }

    /// The Link Control this transmission carries.
    pub fn link_control(&self) -> udmr::LinkControl {
        self.lc
    }

    /// The colour code.
    pub fn cc(&self) -> u8 {
        self.cc
    }

    /// The configured timeslot (1 or 2).
    pub fn ts(&self) -> u8 {
        self.ts
    }

    /// Whether the frame ring has room for another 9-byte AMBE+2 frame and the transmission has not been ended.
    pub fn wants_frame(&self) -> bool {
        self.len < DMR_VOICE_RING as u8 && !self.ending && self.stage != DStage::Done
    }

    /// Queue one 9-byte AMBE+2 frame (72 channel bits, MSB first); `end` marks the last frame of the call, after
    /// which the generator sends the Terminator with LC. False when the ring is full or the call has ended.
    pub fn push_frame(&mut self, frame: &[u8; DMR_VOICE_FRAME_BYTES], end: bool) -> bool {
        if !self.wants_frame() {
            return false;
        }
        let at = (self.head as usize + self.len as usize) % DMR_VOICE_RING;
        self.frames[at] = *frame;
        self.len += 1;
        if end {
            self.ending = true;
        }
        true
    }

    /// End the call after the frames already queued: any partial burst is padded with zero frames and the
    /// Terminator with LC closes the transmission.
    pub fn finish(&mut self) {
        if self.stage != DStage::Done {
            self.ending = true;
        }
    }

    /// Build the next voice burst (A..F) from three queued frames, consuming them. Returns false while fewer
    /// than three are queued and the call has not ended.
    fn next_voice_burst(&mut self) -> bool {
        if self.len == 0 || (self.len < DMR_VOICE_FRAMES_PER_BURST as u8 && !self.ending) {
            return false;
        }
        let mut payload = [0u8; udmr::lc::VOCODER_BURST_BYTES];
        let have = (self.len as usize).min(DMR_VOICE_FRAMES_PER_BURST);
        for i in 0..DMR_VOICE_FRAMES_PER_BURST {
            if i < have {
                let at = (self.head as usize + i) % DMR_VOICE_RING;
                payload[i * DMR_VOICE_FRAME_BYTES..(i + 1) * DMR_VOICE_FRAME_BYTES]
                    .copy_from_slice(&self.frames[at]);
            }
        }
        self.head = ((self.head as usize + have) % DMR_VOICE_RING) as u8;
        self.len -= have as u8;
        let phase = self.phase;
        let built = if phase == 0 {
            udmr::Burst::voice_with_sync(udmr::Bits::full(&payload), udmr::Kind::MsVoice)
        } else if phase <= 4 {
            let lcss = match phase {
                1 => udmr::Lcss::First,
                2 | 3 => udmr::Lcss::Continuation,
                _ => udmr::Lcss::Last,
            };
            let emb = udmr::Emb::new(self.cc, lcss);
            let block = udmr::Bits::full(&self.embedded);
            let at = (phase as usize - 1) * udmr::lc::EMBEDDED_FRAGMENT_BITS;
            let frag = block.slice(at, udmr::lc::EMBEDDED_FRAGMENT_BITS);
            match frag {
                Some(frag) => udmr::Burst::voice_with_emb(udmr::Bits::full(&payload), &emb, frag),
                None => return false,
            }
        } else {
            let emb = udmr::Emb::new(self.cc, udmr::Lcss::Single);
            let zero = [0u8; udmr::lc::EMBEDDED_FRAGMENT_BITS / 8];
            udmr::Burst::voice_with_emb(udmr::Bits::full(&payload), &emb, udmr::Bits::full(&zero))
        };
        let Ok(burst) = built else {
            return false;
        };
        self.burst = burst.to_bytes();
        self.bit = 0;
        self.emitting = true;
        self.phase = (phase + 1) % 6;
        true
    }

    /// The next symbol: preamble, bursts each followed by 156 guard symbols, then nothing.
    fn next_symbol(&mut self) -> Option<i8> {
        loop {
            if self.emitting {
                if self.bit >= (DMR_BURST_SYMBOLS * 2) as u16 {
                    self.emitting = false;
                    self.guard = DMR_VOICE_GUARD_SYMBOLS as u16;
                    continue;
                }
                let b = &self.burst;
                let bit = |i: u16| -> u8 { (b[(i / 8) as usize] >> (7 - (i % 8) as u8)) & 1 };
                let d = (bit(self.bit) << 1) | bit(self.bit + 1);
                let s = DibitMap::DMR.symbol(d);
                self.bit += 2;
                return Some(s);
            }
            if self.guard > 0 {
                self.guard -= 1;
                return Some(0);
            }
            match self.stage {
                DStage::Preamble => {
                    if self.idx as usize >= DMR_PREAMBLE_SYMBOLS {
                        self.stage = DStage::Voice;
                        self.phase = 0;
                        self.burst = self.header;
                        self.bit = 0;
                        self.emitting = true;
                        continue;
                    }
                    let s = if self.idx % 2 == 0 { 3 } else { -3 };
                    self.idx += 1;
                    return Some(s);
                }
                DStage::Voice => {
                    if self.next_voice_burst() {
                        continue;
                    }
                    if self.ending {
                        self.stage = DStage::Done;
                        self.burst = self.terminator;
                        self.bit = 0;
                        self.emitting = true;
                        continue;
                    }
                    return None;
                }
                DStage::Done => return None,
            }
        }
    }

    /// The next DAC1 sample, or None once the terminator, its guard and the modulator tail are out. While the
    /// voice queue is empty the transmitter holds mid-scale (0), as [`M17VoiceGen`] does.
    #[inline(never)] // in .slow_text (memory.x): not inlined into the fast DigiGen dispatcher
    pub fn next_sample(&mut self) -> Option<i16> {
        if let Some(s) = self.out.take() {
            return Some(s);
        }
        if let Some(sym) = self.next_symbol() {
            self.out.push_symbol(sym);
            return self.out.take();
        }
        if self.stage == DStage::Voice {
            return Some(0);
        }
        if !self.out.tail_done {
            self.out.flush();
            return self.out.take();
        }
        None
    }
}

/// The next symbol of an M17 voice transmission, or None while waiting for a
/// stream frame (or once the EoT marker is done).
#[cfg(feature = "voice")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum VStage {
    Preamble,
    Lsf,
    Stream,
    Eot,
    Done,
}

/// Streaming M17 voice transmitter: a 192-symbol preamble, one LSF stream
/// voice frame, stream frames as the voice task encodes them (each with its
/// LICH chunk and frame number), then the 192-symbol EoT marker once a frame
/// with the EOS bit has played.  The caller pushes the already randomized
/// 46-byte stream payloads ([`crate::voice::encode_voice_payload`]); the
/// generator holds a three-frame ring so the DSP task can refill it ahead.
///
/// M17 voice layout: preamble §1.4.1, LSF stream `DATA_TYPE_VOICE` §2.7,
/// stream frames §2.8.1 (LICH + frame number/payload) and EoT §1.4.5.
#[cfg(feature = "voice")]
pub struct M17VoiceGen {
    lsf_frame: [u8; M17_FRAME_BYTES],
    frames: [[u8; M17_FRAME_BYTES]; 3],
    ends: [bool; 3],
    head: u8,
    len: u8,
    stage: VStage,
    bit: u16,
    idx: u16,
    out: ModOut,
}

#[cfg(feature = "voice")]
impl M17VoiceGen {
    /// A voice stream from `src` to `dst` (48-bit M17 addresses); `None` for a
    /// reserved zero address.
    pub fn new(src: &[u8; 6], dst: &[u8; 6]) -> Option<Self> {
        let lsf = crate::voice::voice_lsf(src, dst)?;
        let mut payload = [0u8; um17::PAYLOAD_BYTES];
        lsf.encode(&mut payload);
        let mut lsf_frame = [0u8; M17_FRAME_BYTES];
        lsf_frame[..2].copy_from_slice(&um17::Sync::Lsf.to_bytes());
        lsf_frame[2..].copy_from_slice(&payload);
        let cfg = TxConfig { amp: M17_TX_AMP, ..TxConfig::m17(RATE_HZ) };
        Some(M17VoiceGen {
            lsf_frame,
            frames: [[0; M17_FRAME_BYTES]; 3],
            ends: [false; 3],
            head: 0,
            len: 0,
            stage: VStage::Preamble,
            bit: 0,
            idx: 0,
            out: ModOut::new(cfg),
        })
    }

    /// Whether the generator's three-frame ring has room for another stream
    /// payload (and the stream is not at its EoT).
    pub fn wants_frame(&self) -> bool {
        self.len < 3 && !matches!(self.stage, VStage::Eot | VStage::Done)
    }

    /// Queue one encoded stream payload (46 bytes after the stream sync burst),
    /// with `end` marking the EOS frame.  False when the ring is full or the
    /// transmission is ending.
    pub fn push_payload(&mut self, payload: &[u8; um17::PAYLOAD_BYTES], end: bool) -> bool {
        if !self.wants_frame() {
            return false;
        }
        let at = (self.head as usize + self.len as usize) % 3;
        let f = &mut self.frames[at];
        f[..2].copy_from_slice(&um17::Sync::Stream.to_bytes());
        f[2..].copy_from_slice(payload);
        self.ends[at] = end;
        self.len += 1;
        true
    }

    fn next_symbol(&mut self) -> Option<i8> {
        loop {
            match self.stage {
                VStage::Preamble => {
                    if self.idx as usize >= M17_PREAMBLE_SYMBOLS {
                        self.stage = VStage::Lsf;
                        self.idx = 0;
                        self.bit = 0;
                        continue;
                    }
                    let s = if self.idx % 2 == 0 { 3 } else { -3 };
                    self.idx += 1;
                    return Some(s);
                }
                VStage::Lsf => {
                    let d = (frame_bit(&self.lsf_frame, self.bit) << 1) | frame_bit(&self.lsf_frame, self.bit + 1);
                    let s = DibitMap::M17.symbol(d);
                    self.bit += 2;
                    if self.bit >= M17_FRAME_BITS {
                        self.bit = 0;
                        self.stage = VStage::Stream;
                    }
                    return Some(s);
                }
                VStage::Stream => {
                    if self.len == 0 {
                        return None;
                    }
                    let f = &self.frames[self.head as usize];
                    let d = (frame_bit(f, self.bit) << 1) | frame_bit(f, self.bit + 1);
                    let s = DibitMap::M17.symbol(d);
                    self.bit += 2;
                    if self.bit >= M17_FRAME_BITS {
                        self.bit = 0;
                        let was_end = self.ends[self.head as usize];
                        self.head = (self.head + 1) % 3;
                        self.len -= 1;
                        if was_end {
                            self.stage = VStage::Eot;
                            self.idx = 0;
                        }
                    }
                    return Some(s);
                }
                VStage::Eot => {
                    if self.idx as usize >= M17_EOT_SYMBOLS {
                        self.stage = VStage::Done;
                        return None;
                    }
                    let s = M17_EOT_PATTERN[(self.idx as usize) % 8];
                    self.idx += 1;
                    return Some(s);
                }
                VStage::Done => return None,
            }
        }
    }

    /// The next DAC1 sample.  While the stream is waiting for its next frame
    /// (the encoder or queue fell behind) it holds the DAC at mid-scale (0);
    /// the frame's symbols resume when one arrives.
    pub fn next_sample(&mut self) -> Option<i16> {
        if let Some(s) = self.out.take() {
            return Some(s);
        }
        if let Some(sym) = self.next_symbol() {
            self.out.push_symbol(sym);
            return self.out.take();
        }
        if self.stage == VStage::Stream {
            return Some(0);
        }
        if !self.out.tail_done {
            self.out.flush();
            return self.out.take();
        }
        None
    }
}

/// Either mode's transmitter, as the DSP task plays it. One static signal holds it, so the M17 generator's
/// 584 bytes and DMR's 344 share the larger footprint.
#[allow(clippy::large_enum_variant)]
pub enum DigiGen {
    M17(M17Gen),
    Dmr(DmrGen),
    #[cfg(feature = "voice")]
    M17Voice(M17VoiceGen),
    #[cfg(feature = "voice")]
    DmrVoice(DmrVoiceGen),
}

impl DigiGen {
    #[inline]
    pub fn next_sample(&mut self) -> Option<i16> {
        match self {
            DigiGen::M17(g) => g.next_sample(),
            DigiGen::Dmr(g) => g.next_sample(),
            #[cfg(feature = "voice")]
            DigiGen::M17Voice(g) => g.next_sample(),
            #[cfg(feature = "voice")]
            DigiGen::DmrVoice(g) => g.next_sample(),
        }
    }
}

/// One of [`DigiCfg`]'s fields, as the UI sends it to the Radio task.
impl DigiCfg {
    /// DMR subscriber ID (24 bits).
    pub const DMR_ID: u8 = 0;
    /// DMR talkgroup (24 bits).
    pub const DMR_TG: u8 = 1;
    /// DMR colour code (low nibble) and timeslot (bit 4, 1 or 2).
    pub const DMR_CC_TS: u8 = 2;
    /// M17 source address, 48 bits big endian.
    pub const M17_SRC: u8 = 3;
    /// M17 destination address, 48 bits big endian.
    pub const M17_DST: u8 = 4;
    /// DMR destination kind for voice: 0 group call (talkgroup), non-zero unit-to-unit (private contact or ID).
    pub const DMR_UNIT: u8 = 5;

    /// A setting's field and its 48-bit value.
    pub const fn pack(what: u8, value: u64) -> DigiCfg {
        let v = value.to_be_bytes();
        DigiCfg { what, b: [v[2], v[3], v[4], v[5], v[6], v[7]] }
    }

    /// The 48-bit value, big-endian.
    pub const fn value(&self) -> u64 {
        u64::from_be_bytes([0, 0, self.b[0], self.b[1], self.b[2], self.b[3], self.b[4], self.b[5]])
    }
}

/// Encode an M17 address as text (`um17::address::encode`): the 48-bit field as its six big-endian bytes.
pub fn m17_address(text: &str) -> Option<[u8; 6]> {
    um17::address::encode(text).ok()
}

/// The six big-endian bytes of an address as the 48-bit value [`DigiCfg`] carries.
pub fn addr_value(a: &[u8; 6]) -> u64 {
    u64::from_be_bytes([0, 0, a[0], a[1], a[2], a[3], a[4], a[5]])
}

/// The address bytes from [`addr_value`].
pub fn value_addr(v: u64) -> [u8; 6] {
    let b = v.to_be_bytes();
    [b[2], b[3], b[4], b[5], b[6], b[7]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::{Decoder, DmrData, Found, M17Kind};
    use std::vec::Vec;

    /// What the air carries, at the decoder slot's 24 kHz (`decoders::RATE_HZ`): the DAC-to-air chain inverts,
    /// so negate the DAC samples and take every other one.
    fn air_half(audio: &[i16]) -> Vec<i16> {
        audio.iter().step_by(2).map(|&x| x.saturating_neg()).collect()
    }

    fn collect_m17(text: &str, src: &str, dst: &str) -> Vec<i16> {
        let mut g = M17Gen::new(text, src, dst).expect("generator");
        let mut v = Vec::new();
        while let Some(s) = g.next_sample() {
            v.push(s);
        }
        v
    }

    fn collect_dmr(text: &str, cc: u8, ts: u8, source: u32, dest: u32) -> Vec<i16> {
        let mut g = DmrGen::new(text, cc, ts, source, dest).expect("generator");
        let mut v = Vec::new();
        while let Some(s) = g.next_sample() {
            v.push(s);
        }
        v
    }

    /// The symbols a generator makes before modulation, for the exact-length and EoT checks.
    fn m17_symbols(text: &str, src: &str, dst: &str) -> Vec<i8> {
        let mut g = M17Gen::new(text, src, dst).expect("generator");
        let mut v = Vec::new();
        while let Some(s) = g.next_symbol() {
            v.push(s);
        }
        v
    }

    /// M17: host loop generator -> u4fsk::Demodulator -> um17 decodes the LSF (message in META) and the packet
    /// frame (the same SMS), and the exact symbol/sample lengths and EoT marker are as specified.
    #[test]
    fn m17_generates_and_decodes_lsf_packet_and_sms() {
        let text = "Hola desde Ferrite";
        let src = "AB1CD";
        let dst = "M17-M17 C";
        // 18 characters: 2 META blocks and one packet frame (22 bytes with CRC and type).
        let g = M17Gen::new(text, src, dst).expect("generator");
        assert_eq!(g.frames(), 3, "2 LSF frames + 1 packet frame");
        let syms = m17_symbols(text, src, dst);
        let want_symbols = M17_PREAMBLE_SYMBOLS + 3 * 192 + M17_EOT_SYMBOLS;
        assert_eq!(syms.len(), want_symbols);
        assert!(syms[..M17_PREAMBLE_SYMBOLS].chunks(2).all(|c| c == [3, -3]), "the preamble is +3, -3");
        // The EoT marker is the 192-symbol repetition of 0x555D.
        let eot = &syms[M17_PREAMBLE_SYMBOLS + 3 * 192..];
        assert_eq!(eot.len(), M17_EOT_SYMBOLS);
        assert!(eot.iter().enumerate().all(|(i, &s)| s == M17_EOT_PATTERN[i % 8]), "EoT 0x555D");
        // DAC samples: one per 1/4800 s symbol plus the modulator's 4-symbol flush.
        let audio = collect_m17(text, src, dst);
        assert_eq!(audio.len(), want_symbols * 10 + 40);
        assert!(audio.iter().any(|&x| x.abs() > 3_000), "the signal is at the calibrated amplitude");

        // The demodulator sees the DAC samples inverted on air; its inverted setting restores the baseband.
        let cfg = u4fsk::RxConfig { inverted: true, ..u4fsk::RxConfig::m17(RATE_HZ) };
        let mut demod = u4fsk::Demodulator::new(cfg);
        let mut bits: Vec<u8> = Vec::new();
        demod.push_each(&audio, |s| {
            let d = DibitMap::M17.dibit(s.level()).expect("a valid level");
            bits.push((d >> 1) & 1);
            bits.push(d & 1);
        });
        // Find each sync burst and decode the 368 bits after it with um17.
        let mut lsfs = 0;
        let mut packets = 0;
        let mut lsf_dst = [0u8; 6];
        let mut lsf_sms = um17::sms::Sms::new();
        let mut packet_text: Option<std::string::String> = None;
        let mut i = 0;
        while i + 16 <= bits.len() {
            let mut w = 0u16;
            for &b in &bits[i..i + 16] {
                w = (w << 1) | b as u16;
            }
            let sync = um17::Sync::of(w);
            if let Some(kind) = sync {
                if i + 16 + um17::PAYLOAD_BITS > bits.len() {
                    break;
                }
                let mut soft = [0i8; um17::PAYLOAD_BITS];
                for (k, &b) in bits[i + 16..i + 16 + um17::PAYLOAD_BITS].iter().enumerate() {
                    soft[k] = um17::sure(b);
                }
                match kind {
                    um17::Sync::Lsf => {
                        let l = um17::Lsf::decode(&soft).expect("LSF CRC");
                        assert_eq!(l.src, um17::address::encode(src).unwrap());
                        assert_eq!(l.dst, um17::address::encode(dst).unwrap());
                        assert_eq!(l.kind.meta(), um17::Meta::Text);
                        if l.meta[0] != 0 {
                            if let Some(t) = lsf_sms.push(&l.meta) {
                                lsf_dst = l.dst;
                                assert_eq!(t, text);
                            }
                        }
                        lsfs += 1;
                    }
                    um17::Sync::Packet => {
                        let p = um17::packet::PacketFrame::decode(&soft).expect("packet frame");
                        assert!(p.end, "one frame carries the SMS");
                        // Reassemble through um17's assembler and check its CRC and text.
                        let mut asm = um17::packet::Assembler::new();
                        packets += 1;
                        let _ = asm.push(&p);
                        let t = um17::sms::text(asm.data()).expect("the SMS text");
                        packet_text = Some(std::string::String::from(t));
                    }
                    _ => {}
                }
                i += 16 + um17::PAYLOAD_BITS;
            } else {
                i += 1;
            }
        }
        assert_eq!(lsfs, 2, "two LSF frames for two META blocks");
        assert_eq!(packets, 1);
        assert_eq!(lsf_dst, um17::address::encode(dst).unwrap());
        assert_eq!(packet_text.as_deref(), Some(text));
    }

    /// DMR: host loop generator -> u4fsk::Demodulator -> udmr reads back the CACH's timeslot, the Slot Type's
    /// colour code and the same UDT short message; lengths are exact and noise does not break the chain.
    #[test]
    fn dmr_generates_and_decodes_udt_short_data() {
        let text = "Hola desde Ferrite";
        let (cc, ts, source, dest) = (5u8, 2u8, 0x0000_0007u32, 0x0000_0042u32);
        let g = DmrGen::new(text, cc, ts, source, dest).expect("generator");
        assert_eq!(g.slots(), 3, "header + two blocks for 18 octets");
        let mut audio = collect_dmr(text, cc, ts, source, dest);
        let syms = DMR_PREAMBLE_SYMBOLS + 3 * DMR_SLOT_SYMBOLS;
        assert_eq!(audio.len(), syms * 10 + 60, "preamble + three 30 ms outbound slots + DMR span-6 flush");
        // The demodulator's matched filter trails the audio: a little silence lets the last slot out (the
        // firmware's playback writes two silent halves after every generator).
        audio.extend(core::iter::repeat_n(0i16, 16 * 10));

        let cfg = u4fsk::RxConfig { inverted: true, ..u4fsk::RxConfig::dmr(RATE_HZ) };
        let mut demod = u4fsk::Demodulator::new(cfg);
        let mut bits: Vec<u8> = Vec::new();
        demod.push_each(&audio, |s| {
            // The two soft bits of a symbol, hard: the sign and the inner/outer decision.
            let d = DibitMap::DMR.dibit(s.level()).expect("a valid level");
            bits.push((d >> 1) & 1);
            bits.push(d & 1);
        });
        // Walk the stream with udmr's sync detector and parse each outbound slot around its sync.
        let mut det = udmr::sync::SyncDetector::new(4);
        let mut slots = 0;
        let mut cc_seen = 0;
        let mut ts_seen = 0;
        let mut pdus: Vec<[u8; udmr::shortdata::PDU_BYTES]> = Vec::new();
        for &bit in bits.iter() {
            let Some(hit) = det.push(bit != 0) else { continue };
            if hit.kind != udmr::sync::Kind::BsData || hit.at < 132 {
                continue;
            }
            let start = hit.at as usize - 132;
            if start + udmr::SLOT_BITS > bits.len() {
                continue;
            }
            let mut b = [0u8; udmr::SLOT_BYTES];
            for k in 0..udmr::SLOT_BITS {
                if bits[start + k] != 0 {
                    b[k / 8] |= 0x80 >> (k % 8);
                }
            }
            let (slot, _fixed) = udmr::OutboundSlot::from_bytes(&b).expect("outbound slot");
            ts_seen = match slot.cach.channel {
                udmr::TdmaChannel::One => 1,
                udmr::TdmaChannel::Two => 2,
            };
            let (st, _) = slot.burst.slot_type().expect("slot type");
            cc_seen = st.cc;
            let (pdu, _) = slot.burst.pdu().expect("BPTC");
            pdus.push(pdu);
            slots += 1;
        }
        assert_eq!(slots, 3, "header and two blocks");
        assert_eq!(cc_seen, cc, "the Slot Type's colour code");
        assert_eq!(ts_seen, ts, "the CACH's timeslot");
        let slices: Vec<udmr::Bits> = pdus.iter().map(|p| udmr::Bits::full(p)).collect();
        let msg = udmr::ShortData::parse(&slices).expect("UDT message CRC");
        let mut out = [0u8; 64];
        let n = msg.text(&mut out).expect("text");
        assert_eq!(&out[..n], text.as_bytes());
        assert_eq!((msg.header.dest, msg.header.source), (dest, source));
    }

    /// Both modes through the decoder slot: the M17 LSF/packet SMS and the DMR short message come out as the
    /// decoders' findings, and a burst of deterministic noise neither decodes as either mode nor panics.
    #[test]
    fn both_modes_decode_in_the_slot_and_noise_is_safe() {
        let m17 = air_half(&collect_m17("QSL de AB1CD", "AB1CD", "@ALL"));
        let mut d = Decoder::m17();
        let mut m17_frames = Vec::new();
        for chunk in m17.chunks(192) {
            d.push(chunk, |f| {
                if let Found::M17(m) = f {
                    m17_frames.push(*m);
                }
            });
        }
        assert!(m17_frames.iter().any(|f| f.kind == M17Kind::Lsf), "an LSF finding");
        assert!(m17_frames.iter().any(|f| f.kind == M17Kind::Packet && f.sms.as_str() == Some("QSL de AB1CD")));

        let mut dmr = air_half(&collect_dmr("Hola Ferrite", 7, 1, 0x123456, 0x42));
        dmr.resize(dmr.len().div_ceil(192) * 192 + 192, 0);
        let mut d = Decoder::dmr();
        let mut dmr_frames = Vec::new();
        for chunk in dmr.chunks(192) {
            d.push(chunk, |f| {
                if let Found::Dmr(m) = f {
                    dmr_frames.push(*m);
                }
            });
        }
        let sms = dmr_frames.iter().find_map(|f| match f.data {
            DmrData::Sms { dest: _, source: _, group: _, text } => Some((f.cc, f.slot, text)),
            _ => None,
        });
        let (cc, slot, text) = sms.expect("a DMR short message");
        assert_eq!((cc, slot, text.as_str()), (7, 1, Some("Hola Ferrite")));

        // Deterministic full-scale noise: no findings (or at most chance ones that pass every check far too
        // rarely to count), and no panic.
        let mut seed = 0x2545_F491u32;
        let noise: Vec<i16> = (0..24_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 16) as i16
            })
            .collect();
        for mut d in [Decoder::m17(), Decoder::dmr()] {
            let mut found = 0;
            for chunk in noise.chunks(192) {
                d.push(chunk, |_| found += 1);
            }
            assert!(found <= 1, "noise made {found} findings");
        }
    }

    /// A little noise on top of the signal still decodes the M17 packet SMS: the generator's levels are
    /// coherent enough for the demodulator's slicer with a fraction of the amplitude in noise.
    #[test]
    fn mild_noise_does_not_break_m17() {
        let mut seed = 0x1234_5678u32;
        let mut audio = collect_m17("Noise QSO", "N0CALL", "AB1CD");
        for s in audio.iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n = ((seed >> 24) as i32 - 128) * 8; // +-1024
            *s = (*s as i32 + n).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        let audio = air_half(&audio);
        let mut d = Decoder::m17();
        let mut got = false;
        for chunk in audio.chunks(192) {
            d.push(chunk, |f| {
                if let Found::M17(m) = f {
                    if m.kind == M17Kind::Packet && m.sms.as_str() == Some("Noise QSO") {
                        got = true;
                    }
                }
            });
        }
        assert!(got, "the packet SMS survives mild noise");
    }

    /// The same for DMR: mild deterministic noise over the slots still decodes the short message.
    #[test]
    fn mild_noise_does_not_break_dmr() {
        let mut seed = 0x9E37_79B9u32;
        let mut audio = collect_dmr("Noise QSO", 3, 1, 0x1234, 0x42);
        for s in audio.iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n = ((seed >> 24) as i32 - 128) * 6; // +-768
            *s = (*s as i32 + n).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        let mut audio = air_half(&audio);
        audio.resize(audio.len().div_ceil(192) * 192 + 192, 0);
        let mut d = Decoder::dmr();
        let mut got = false;
        for chunk in audio.chunks(192) {
            d.push(chunk, |f| {
                if let Found::Dmr(m) = f {
                    if let DmrData::Sms { text, .. } = m.data {
                        if text.as_str() == Some("Noise QSO") {
                            got = true;
                        }
                    }
                }
            });
        }
        assert!(got, "the DMR short message survives mild noise");
    }

    /// The DAC inversion: the first preamble symbol (+3) leaves the DAC negative, as the TX tests know.
    #[test]
    fn dac_inversion_keeps_the_air_polarity() {
        let audio = collect_m17("x", "AB1CD", "AB1CD");
        // The preamble's first +3 symbol's centre is stress-free to find: it is the first large swing.
        let peak_neg = audio.iter().take(200).any(|&x| x < -3_000);
        let peak_pos = audio.iter().take(200).any(|&x| x > 3_000);
        assert!(peak_neg && peak_pos, "the alternating preamble swings both ways");
        // On air the polarity is the specification's: negating the DAC samples (and taking the decoder slot's
        // 24 kHz rate), the demodulator in its normal polarity decodes the LSF.
        let air: Vec<i16> = audio.iter().step_by(2).map(|&x| x.saturating_neg()).collect();
        let mut d = Decoder::m17();
        let mut lsf = false;
        for chunk in air.chunks(192) {
            d.push(chunk, |f| {
                if let Found::M17(m) = f {
                    if m.kind == M17Kind::Lsf {
                        lsf = true;
                    }
                }
            });
        }
        assert!(lsf, "the non-inverted air signal decodes");
    }

    /// The configuration fields pack and unpack to 48 bits and the command still fits its 8 bytes.
    #[test]
    fn cfg_packing_fits_a_command() {
        let a = addr_value(&um17::address::encode("AB1CD").unwrap());
        let c = DigiCfg::pack(DigiCfg::M17_SRC, a);
        assert_eq!(value_addr(c.value()), um17::address::encode("AB1CD").unwrap());
        assert!(core::mem::size_of::<DigiCfg>() <= 8);
        let ts = DigiCfg::pack(DigiCfg::DMR_CC_TS, 5 | (2 << 4));
        assert_eq!(ts.value() as u8, 5 | (2 << 4));
    }

    /// DMR voice TX host loop: `DmrVoiceGen` preamble, Voice LC Header, one six-burst superframe from 18
    /// 9-byte AMBE frames and the Terminator with LC -> DAC samples (negated, half-rate) -> `Decoder::dmr()`
    /// returns every burst's 27 vocoder bytes unchanged, the colour code, and the header, embedded and
    /// terminator Link Controls (group and unit-to-unit); the MS bursts carry no CACH (slot 0).
    #[test]
    fn dmr_voice_generator_roundtrip_recovers_ambe_and_lc() {
        use crate::decoders::{Decoder, DmrData, Found};

        fn run(group: bool, cc: u8, ts: u8, source: u32, dest: u32) {
            let mut frames = [[0u8; 9]; 18];
            let mut seed = 0x1234_5678u32;
            for (i, f) in frames.iter_mut().enumerate() {
                let mut info = [0u8; udmr::ambe::INFO_BITS];
                for b in info.iter_mut() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *b = ((seed >> 31) & 1) as u8;
                }
                info[0] = (i as u8) & 1;
                *f = udmr::ambe::encode_frame(&info);
            }
            let want_lc = if group {
                udmr::LinkControl::group(dest, source)
            } else {
                udmr::LinkControl::unit(dest, source)
            };
            let mut g = DmrVoiceGen::new(source, dest, group, cc, ts);
            assert_eq!((g.cc(), g.ts(), g.link_control()), (cc, ts, want_lc));
            for (i, f) in frames.iter().enumerate() {
                assert!(g.push_frame(f, i == frames.len() - 1), "frame {i}");
            }
            assert!(!g.wants_frame(), "the call is ended: no more frames");
            let mut audio = Vec::new();
            while let Some(s) = g.next_sample() {
                audio.push(s);
                assert!(audio.len() < 100_000, "generator did not stop");
            }
            // Preamble + 8 bursts (header, six voice, terminator) of 132 + 156 symbols, ten samples each, plus
            // the DMR span-6 flush tail.
            let syms = DMR_PREAMBLE_SYMBOLS + 8 * DMR_VOICE_FRAME_SYMBOLS;
            assert_eq!(audio.len(), syms * 10 + 60);
            let mut air = air_half(&audio);
            air.extend(core::iter::repeat_n(0i16, 192 * 2));

            let mut d = Decoder::dmr();
            let mut voices: Vec<[u8; 27]> = Vec::new();
            let mut headers = Vec::new();
            let mut terms = Vec::new();
            let mut embedded = Vec::new();
            let mut ccs = Vec::new();
            for chunk in air.chunks(192) {
                d.push(chunk, |f| {
                    if let Found::Dmr(f) = f {
                        if let Some(v) = f.voice {
                            voices.push(v);
                            ccs.push(f.cc);
                            assert!(matches!(f.data, DmrData::Voice));
                            assert_eq!(f.slot, 0, "an MS burst has no CACH");
                            assert_eq!(f.sync, udmr::Kind::MsVoice);
                            if let Some(lc) = f.lc {
                                embedded.push(lc);
                            }
                        } else if let Some(lc) = f.lc {
                            match f.data {
                                DmrData::Other(udmr::DataType::VoiceLcHeader) => {
                                    assert_eq!(f.sync, udmr::Kind::MsData);
                                    assert_eq!(f.slot, 0);
                                    headers.push((f.cc, lc));
                                }
                                DmrData::Other(udmr::DataType::TerminatorWithLc) => {
                                    assert_eq!(f.sync, udmr::Kind::MsData);
                                    assert_eq!(f.slot, 0);
                                    terms.push((f.cc, lc));
                                }
                                other => panic!("unexpected LC burst {other:?}"),
                            }
                        }
                    }
                });
            }
            assert_eq!(headers.len(), 1, "one Voice LC Header");
            assert_eq!(headers[0], (cc, want_lc));
            assert_eq!(voices.len(), 6, "six voice bursts A..F");
            assert_eq!(ccs[0], 0, "burst A carries a sync, not an EMB");
            assert!(ccs[1..].iter().all(|&c| c == cc), "bursts B..F carry CC in their EMB: {ccs:?}");
            for b in 0..6 {
                let mut want = [0u8; 27];
                for i in 0..3 {
                    want[i * 9..(i + 1) * 9].copy_from_slice(&frames[b * 3 + i]);
                }
                assert_eq!(voices[b], want, "burst {b} AMBE bytes");
            }
            assert_eq!(embedded, std::vec![want_lc], "the embedded LC decoded from bursts B..E");
            assert_eq!(terms.len(), 1, "one Terminator with LC");
            assert_eq!(terms[0], (cc, want_lc.terminator()));
        }

        run(true, 5, 2, 0x0012_3456, 0x00AB_CDEF);
        run(false, 9, 1, 0x0000_0007, 0x0000_0042);
    }

    /// A call that ends with a partial burst: the missing frames are zero-padded to finish the burst, then the
    /// Terminator with LC closes the transmission and `next_sample` returns None.  Before any frames are queued
    /// the generator holds mid-scale after the header while waiting for voice.
    #[test]
    fn dmr_voice_generator_pads_a_partial_burst_and_closes_cleanly() {
        let mut g = DmrVoiceGen::new(7, 0x42, true, 3, 1);
        let frame = [0x11u8; 9];
        // No frame yet: preamble and header are emitted, then the voice stage holds mid-scale (0).
        let head = (DMR_PREAMBLE_SYMBOLS + DMR_VOICE_FRAME_SYMBOLS) * 10;
        let mut seen_signal = false;
        for _ in 0..head {
            let s = g.next_sample().expect("preamble and header samples");
            seen_signal |= s != 0;
        }
        assert!(seen_signal, "the preamble and header were transmitted");
        for _ in 0..200 {
            assert_eq!(g.next_sample(), Some(0), "waiting for voice frames");
        }
        // Four frames: one complete burst and one frame of the next, padded with zeros.
        for i in 0..4 {
            assert!(g.push_frame(&frame, i == 3));
        }
        assert!(!g.wants_frame());
        let mut tail = Vec::new();
        while let Some(s) = g.next_sample() {
            tail.push(s);
            assert!(tail.len() < 100_000, "generator did not stop");
        }
        // Two voice bursts plus the terminator, each 60 ms, then the modulator tail.
        let syms = 3 * DMR_VOICE_FRAME_SYMBOLS;
        assert_eq!(tail.len(), syms * 10 + 60);
    }

    /// Silence: a sender that has not been given a message, or an empty one, makes nothing.
    #[test]
    fn invalid_messages_make_no_generator() {
        assert!(M17Gen::new("", "AB1CD", "AB1CD").is_none());
        assert!(M17Gen::new("x", "AB1CD", "").is_none());
        assert!(DmrGen::new("", 1, 1, 1, 1).is_none());
        assert!(DmrGen::new(&std::string::String::from_utf8(std::vec![b'A'; 40]).unwrap(), 1, 1, 1, 1).is_none());
    }

}
