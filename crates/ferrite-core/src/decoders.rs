//! The decoder slot. The radio runs one decoder at a time, so the active one lives in a single static of this
//! enum and every decoder shares its memory: the slot is as large as the largest. FT8/FT4 (uft48) and WSPR
//! (uwspr), about 12.75 KB each, join when their audio path is in (milestone 6); the budget below already holds
//! them.
//!
//! The two 4FSK modes share one modem ([`u4fsk`]) at [`RATE_HZ`] and differ only in their frame layer: [`M17Rx`]
//! puts [`um17`]'s link set-up, stream and packet frames on the demodulator's soft bits, and [`DmrRx`] puts
//! [`udmr`]'s bursts, CSBKs and short messages on them. Neither transmits: a mode's transmission is a milestone of
//! its own.

use udsc::Receiver as Dsc;
use uafsk::Demodulator as Afsk;

/// Audio rate the DSP task feeds the decoders.
pub const RATE_HZ: u32 = 24_000;

/// RAM the slot may take: FT8's or WSPR's footprint.
pub const BUDGET: usize = 13 * 1024;

#[allow(clippy::large_enum_variant)] // the slot is as large as its largest decoder by design
#[repr(C, u8)]
pub enum Decoder {
    Off = 0,
    /// APRS and other 1200-baud AFSK packet (uaprs parses the frames).
    Afsk(Afsk) = 1,
    /// Marine DSC, channel 70.
    Dsc(Dsc) = 2,
    /// SSTV pictures (chapter 27a), while the SSTV screen is open.
    Sstv(usstv::Decoder) = 3,
    /// ACARS (ACARS-11), while the ACARS screen is open and the radio tuned for it.
    Acars(crate::acarsrx::Demod) = 4,
    /// M17 (M17-1): its frames and the 4FSK modem under them.
    M17(M17Rx) = 5,
    /// DMR Tier II (DMR-1): its bursts and the 4FSK modem under them.
    Dmr(DmrRx) = 6,
}

/// A screen that takes the slot while it's open, the other decoders waiting (SSTV-1, ACARS-11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    None,
    Sstv,
    Acars,
}

/// What a decoder found, handed to the event bus.
pub enum Found<'a> {
    Frame(&'a [u8]),
    /// An FX.25 block, collected but not corrected (APRS-44): too slow for the DSP task, so the APRS task
    /// corrects it ([`uafsk::Fx25Block::decode`]).
    Fx25(&'a uafsk::Fx25Block),
    /// A frame heard but not decoded (APRS-56): its FCS failed on every slicer.
    Miss(&'a uafsk::Miss),
    Call(&'a udsc::Call<'a>),
    /// SSTV-2: a picture started (its VIS code), a line of it, or its end (whole or not).
    SstvStart(u8),
    SstvLine(u16, &'a [u16; usstv::mode::WIDTH]),
    SstvEnd(bool),
    /// ACARS-11: a frame's bytes after SOH, up to its CRC.
    Acars(&'a [u8]),
    /// M17-1: a frame of M17's (its link set-up, or a stream, packet or BERT frame).
    M17(&'a M17Frame),
    /// DMR-1: one burst of a DMR slot (a CSBK, a short message, or a voice burst announcing a call).
    Dmr(&'a DmrFrame),
}

// ---- M17 and DMR: the 4FSK modes -----------------------------------------------------------------------------
//
// One modem, two frame layers. The demodulator (u4fsk) hands symbols as soft values in Q8 symbol steps with a
// confidence each; both layers want soft bits (sign = the bit, magnitude = how sure), which is what
// [`soft_bits`] makes of a symbol: M17 and DMR carry a dibit per symbol, its first bit the level's sign.

/// Symbols a second in both modes: 4800, two bits each, 9600 bit/s.
pub const SYMBOLS_HZ: u32 = 4_800;

/// Characters a callsign (an M17 address) can have: nine of the alphabet, and a hash address's `#`.
pub const CALLSIGN_CHARS: usize = um17::address::CHARS + 1;

/// Longest text a finding carries. A DMR short message is 34 octets at most; an M17 packet's SMS can be longer,
/// and is cut (the finding says so).
pub const SMS_BYTES: usize = 64;

/// An M17 address as text: a callsign, `@ALL`, or a hash address.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Callsign {
    b: [u8; CALLSIGN_CHARS],
    len: u8,
}

impl Callsign {
    /// No callsign: a frame heard before its link set-up, or one whose address has no text form.
    pub const NONE: Callsign = Callsign { b: [0; CALLSIGN_CHARS], len: 0 };

    /// The text of an M17 address, [`Callsign::NONE`] for a reserved or application-extended one.
    pub fn of(addr: &um17::Address) -> Callsign {
        let Some(t) = um17::address::decode(addr) else {
            return Callsign::NONE;
        };
        let s = t.as_bytes();
        let mut c = Callsign::NONE;
        c.len = s.len().min(CALLSIGN_CHARS) as u8;
        c.b[..c.len as usize].copy_from_slice(&s[..c.len as usize]);
        c
    }

    /// The characters, always ASCII.
    pub fn as_str(&self) -> &str {
        // Only the address alphabet and '#' ever go in.
        um17::utf8::decode(&self.b[..self.len as usize]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl core::fmt::Debug for Callsign {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// A message's text, as a finding carries it: UTF-8, cut to [`SMS_BYTES`] when longer (`cut` says so).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SmsText {
    b: [u8; SMS_BYTES],
    len: u8,
    cut: bool,
}

impl SmsText {
    /// No text: a frame that carried none.
    pub const NONE: SmsText = SmsText { b: [0; SMS_BYTES], len: 0, cut: false };

    /// `bytes` as a finding's text, cut to what one holds.
    pub fn of(bytes: &[u8]) -> SmsText {
        let mut t = SmsText::NONE;
        t.len = bytes.len().min(SMS_BYTES) as u8;
        t.cut = bytes.len() > SMS_BYTES;
        t.b[..t.len as usize].copy_from_slice(&bytes[..t.len as usize]);
        t
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.b[..self.len as usize]
    }

    /// The text as UTF-8, when it is (both modes send UTF-8, and a damaged frame may not).
    pub fn as_str(&self) -> Option<&str> {
        um17::utf8::decode(self.as_bytes())
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The text was longer than a finding holds: it is the first [`SMS_BYTES`] of it.
    pub fn cut(&self) -> bool {
        self.cut
    }
}

impl core::fmt::Debug for SmsText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.as_str() {
            Some(s) => write!(f, "{s:?}"),
            None => write!(f, "{:?}", self.as_bytes()),
        }
    }
}

/// Which of M17's frames the sync burst announced.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum M17Kind {
    /// A link set-up frame: what the transmission is, from whom, to whom.
    Lsf,
    /// A stream frame: a link that keeps going (voice, data, or both).
    Stream,
    /// A packet frame: a slice of a message.
    Packet,
    /// A bit error rate test frame: only its sync is read.
    Bert,
}

impl M17Kind {
    const fn of(s: um17::Sync) -> M17Kind {
        match s {
            um17::Sync::Lsf => M17Kind::Lsf,
            um17::Sync::Stream => M17Kind::Stream,
            um17::Sync::Packet => M17Kind::Packet,
            um17::Sync::Bert => M17Kind::Bert,
        }
    }

    /// A short name, for the decode log.
    pub const fn name(self) -> &'static str {
        match self {
            M17Kind::Lsf => "LSF",
            M17Kind::Stream => "stream",
            M17Kind::Packet => "packet",
            M17Kind::Bert => "BERT",
        }
    }
}

/// An M17 frame heard: what it was, who it named, and the message it carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M17Frame {
    pub kind: M17Kind,
    /// The destination and source of the last link set-up frame heard: stream and packet frames do not repeat
    /// them, so a receiver that arrived late fills them from its first LSF.
    pub dst: Callsign,
    pub src: Callsign,
    /// Stream mode (else packet mode), from the TYPE field.
    pub stream: bool,
    /// Stream mode's data type: 1 data, 2 voice, 3 voice and data.
    pub data_type: u8,
    /// The channel access number, 0 to 15.
    pub can: u8,
    /// The TYPE field names encryption: the payload is left as it arrives.
    pub encrypted: bool,
    /// Stream frames: the frame number, and whether it ends the stream.
    pub number: u16,
    pub end: bool,
    /// Stream frames: which of the LSF's six 40-bit chunks the LICH repeated (0 to 5).
    pub lich: u8,
    /// The mean confidence of the frame's soft bits: 0 (a coin toss each) to 255 (every bit at full swing).
    pub confidence: u8,
    /// A text message the frame carried: a packet's whole SMS, or the LSF META's blocks once all of them are in.
    pub sms: SmsText,
    /// Voice branch: a stream frame's 16-byte payload when its LSF said DATA TYPE voice or voice+data and the
    /// stream is not encrypted, for the voice path to decode (Codec 2 3200).  `None` for every other frame and
    /// every build without `voice`.
    #[cfg(any(feature = "voice", test))]
    pub voice: Option<[u8; um17::stream::DATA_BYTES]>,
}

/// The finding before any field is known.
const NO_M17: M17Frame = M17Frame {
    kind: M17Kind::Lsf,
    dst: Callsign::NONE,
    src: Callsign::NONE,
    stream: false,
    data_type: 0,
    can: 0,
    encrypted: false,
    number: 0,
    end: false,
    lich: 0,
    confidence: 0,
    sms: SmsText::NONE,
    #[cfg(any(feature = "voice", test))]
    voice: None,
};

/// What a DMR burst carried.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DmrData {
    /// A control signalling block: its opcode, and the two addresses it names (`target` is the talkgroup of a
    /// group call, `source` the caller).
    Csbk {
        opcode: u8,
        target: u32,
        source: u32,
        group: bool,
    },
    /// A short message (UDT) with all its blocks in and its CRC checked: the text.
    Sms {
        dest: u32,
        source: u32,
        group: bool,
        text: SmsText,
    },
    /// A voice burst: a call is up (its vocoder is not this crate's business). Under `voice` (or in tests) the
    /// burst's 216 vocoder bits are carried in [`DmrFrame::voice`].
    Voice,
    /// A data burst of a type this receiver does not read yet.
    Other(udmr::DataType),
}

/// A DMR burst heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmrFrame {
    /// The sync its centre carried.
    pub sync: udmr::sync::Kind,
    /// The colour code, 0 to 15: the Slot Type's (data) or the EMB's (voice).
    pub cc: u8,
    /// The TDMA channel its CACH named (1 or 2); 0 for a mobile station's burst, which has no CACH.
    pub slot: u8,
    pub data: DmrData,
    /// Bits the codes put right: the Slot Type's Golay, the BPTC, the EMB.
    pub fixed: u8,
    /// Bits of the 48-bit sync that did not match.
    pub sync_errors: u8,
    /// The mean confidence of the burst's soft bits, 0 to 255.
    pub confidence: u8,
    /// Voice branch: a voice burst's 216 vocoder bits, VS(215) first (ETSI TS 102 361-1 §6.1): three contiguous
    /// 72-bit AMBE+2 frames, 27 bytes. None for a data or control burst.
    #[cfg(any(feature = "voice", test))]
    pub voice: Option<[u8; udmr::ambe::BURST_BYTES]>,
    /// Voice branch: the Link Control this burst carried or completed — the Voice LC Header, a Terminator with LC,
    /// or the embedded LC whose last fragment arrived in this burst. None when the burst carries none.
    #[cfg(any(feature = "voice", test))]
    pub lc: Option<udmr::LinkControl>,
}

/// The two soft bits a 4FSK symbol carries, the dibit's first bit first: positive a one, negative a zero, the
/// magnitude how sure (0 an erasure, 127 certain). This is the form um17's and udmr's decoders take, and the
/// distances are the constellation's: the first bit's boundary is zero, the second's two symbol steps out.
///
/// Both protocols' maps read the levels the same way (`DibitMap::M17` and `DibitMap::DMR` are equal): `00` is +1,
/// `01` +3, `10` −1, `11` −3, so a negative level carries a *one* as its first bit and inner levels a zero as
/// their second.
fn soft_bits(s: &u4fsk::Symbol) -> (i8, i8) {
    let v = s.value as i32;
    let a = v.unsigned_abs() as i32;
    let step = u4fsk::Symbol::SCALE as i32;
    // The first bit is the sign: three symbol steps from its boundary at the most, so the outer level is certain.
    let sign = ((a.min(3 * step) * 127) / (3 * step)) as i8;
    // The second bit is inner against outer: its boundary sits two steps out, one step either side.
    let off = a - 2 * step;
    let mag = ((off.unsigned_abs() as i32 * 127) / step).min(127) as i8;
    (if v < 0 { sign } else { -sign }, if off < 0 { -mag } else { mag })
}

/// M17's receiver (M17-1): the 4FSK demodulator at [`RATE_HZ`] (α 0.5) and M17's frame layer on its soft bits.
///
/// The chain: the sync burst (16 bits, matched exactly — the four words' patterns are two bits apart at the
/// closest, as the specification has a receiver read them), then 368 payload bits, from which the randomizer, the
/// interleaver, the puncturing and the convolutional code are undone before the LSF's CRC or the LICH's Golay say
/// whether the frame is real.
///
/// Polarity: the specification fixes it (+1 and +3 are positive deviations) and says plainly that a receiver cannot
/// read it off the sync burst — an inverted baseband turns the first bit of every symbol round, which makes an LSF's
/// burst the stream frame's and a packet's the BERT's (Part I §1.6). So a burst is read both ways round, and the
/// frame's own check, the LSF's CRC or the LICH's Golay code, picks the reading; the choice is kept for the rest of
/// the transmission rather than made again for every frame. A packet frame and a BERT frame carry no check of their
/// own, so they are read only in the polarity the last checked frame proved (the specification's, until one does).
///
/// What the air still needs and this does not have: a BERT frame's contents (only its sync burst is read), and the
/// preamble, which is the demodulator's to lock on — the specification's 40 ms of alternating outer symbols (§1.4.1).
///
/// RAM: the packet assembler's 825 bytes and the frame buffers, about 1.3 KB, with the modem's 400.
pub struct M17Rx {
    demod: u4fsk::Demodulator,
    layer: M17Layer,
}

struct M17Layer {
    /// The sync search's window: the last sixteen hard bits, the newest in bit 0.
    win: u16,
    /// The frame's payload as it arrives, soft bits for um17's decoders.
    soft: [um17::Soft; um17::PAYLOAD_BITS],
    at: u16,
    /// What the sync burst announced (in the polarity the specification fixes), while its 368 bits arrive.
    sync: Option<um17::Sync>,
    /// The polarity the last frame that could prove one arrived in: `true` when the baseband is inverted. Kept for
    /// the transmission, so a sync burst is not re-read both ways for every frame.
    inverted: Option<bool>,
    /// The payload's Σ|soft|: its confidence when the frame lands.
    sure: u32,
    /// The last link set-up frame heard.
    lsf: um17::Lsf,
    have_lsf: bool,
    /// The LSF a superframe's six LICH chunks rebuild (a late listener), and which chunks are in.
    chunks: [u8; um17::lsf::BYTES],
    seen: u8,
    /// A packet's frames, put back together (its CRC checked).
    packet: um17::packet::Assembler,
    /// A message being put back together from the LSF's META blocks.
    sms: um17::sms::Sms,
    /// Frames handed over, and frames whose sync was heard but did not decode.
    frames: u32,
    missed: u32,
}

impl M17Rx {
    pub fn new(rate_hz: u32) -> Self {
        M17Rx {
            demod: u4fsk::Demodulator::new(u4fsk::RxConfig::m17(rate_hz)),
            layer: M17Layer {
                win: 0,
                soft: [0; um17::PAYLOAD_BITS],
                at: 0,
                sync: None,
                inverted: None,
                sure: 0,
                lsf: um17::Lsf::new(),
                have_lsf: false,
                chunks: [0; um17::lsf::BYTES],
                seen: 0,
                packet: um17::packet::Assembler::new(),
                sms: um17::sms::Sms::new(),
                frames: 0,
                missed: 0,
            },
        }
    }

    /// The demodulator's estimate of how far the transmitter is from 4800 symbols/s, parts per million: the
    /// readback's line on a bench run.
    pub fn clock_ppm(&self) -> i32 {
        self.demod.clock_ppm()
    }

    /// Frames handed over since the slot got this decoder, and frames that did not decode.
    pub fn counts(&self) -> (u32, u32) {
        (self.layer.frames, self.layer.missed)
    }
}

/// DMR's receiver (DMR-1): the 4FSK demodulator at [`RATE_HZ`] (α 0.2) and DMR's burst layer on its bits.
///
/// The chain: a 48-bit frame sync (up to four wrong bits, either polarity, as [`udmr::sync`] reads them) marks the
/// centre of a burst, which starts 108 bits before it and is 264 bits long; on the outbound channel a 24-bit CACH
/// precedes it, so the slot read is 288 bits and its TDMA channel comes from there. The Slot Type's Golay code and
/// the BPTC(196,96) undo the damage, and the colour code, the CSBK's CRC or the short message's CRC say whether
/// what came out is real. Transmit timing (the 30 ms slots) is the radio's, not here.
pub struct DmrRx {
    demod: u4fsk::Demodulator,
    layer: DmrLayer,
}

/// Dibits kept for the bits a burst has before its sync: a slot with its CACH starts 132 bits (66 dibits) before
/// it, a mobile station's burst 108 (54). A power of two, so the ring's arithmetic is a mask.
const RING: usize = 256;

struct DmrLayer {
    /// The sync search over the received bits, either sense.
    det: udmr::sync::SyncDetector,
    /// The last [`RING`] dibits, and each one's confidence (the two soft bits' magnitudes added).
    ring: [u8; RING],
    conf: [u8; RING],
    at: u8,
    /// Dibits received since the slot got this decoder.
    dibits: u32,
    /// The slot a sync has started, while its remaining bits arrive.
    want: Option<Want>,
    /// A short message's PDUs: its header, then the blocks the header announced.
    pdus: [[u8; udmr::shortdata::PDU_BYTES]; udmr::shortdata::MAX_BLOCKS + 1],
    have: u8,
    need: u8,
    /// The slot being collected: Σ|soft| of its bits.
    sure: u32,
    /// Bursts handed over, and bursts whose sync was heard but did not decode.
    frames: u32,
    missed: u32,
    /// Voice branch: the voice superframe in progress (ETSI TS 102 361-1 §5.1.2.1: after burst A's voice sync,
    /// bursts B to F carry embedded signalling at 60 ms slots on the same TDMA channel).
    #[cfg(any(feature = "voice", test))]
    voice: Option<VoiceTrack>,
    /// Voice branch: the four 32-bit fragments of the embedded LC being collected (B to E) and how many are in.
    #[cfg(any(feature = "voice", test))]
    emb_lc: [u8; udmr::lc::EMBEDDED_LC_BYTES],
    #[cfg(any(feature = "voice", test))]
    emb_lc_state: u8,
}

/// Voice branch: where the next embedded-signalling voice burst of a superframe will start.
#[cfg(any(feature = "voice", test))]
#[derive(Clone, Copy)]
struct VoiceTrack {
    /// Voice sync kind heard at burst A (BS or MS): its outbound slot has a CACH, a mobile burst does not.
    kind: udmr::sync::Kind,
    /// Polarity the burst A sync was read in.
    inverted: bool,
    /// Superframe burst index awaited: 1..=5 for B..F.
    phase: u8,
    /// Absolute dibit index of that slot's first dibit.
    next_at: u32,
}

/// One slot's bits being collected, after its sync said where the slot starts.
struct Want {
    b: [u8; udmr::SLOT_BYTES],
    have: u16,
    /// 288 bits for an outbound slot (its CACH and the burst), 264 for a mobile station's burst.
    total: u16,
    kind: udmr::sync::Kind,
    sync_errors: u8,
    /// The stream arrived inverted (every dibit `d + 2 mod 4`): complemented as the bits go in.
    inverted: bool,
    /// Voice branch: collected from the superframe after burst A (embedded signalling, no sync in its centre).
    #[cfg(any(feature = "voice", test))]
    embedded: bool,
    /// Voice branch: absolute dibit index of the slot's first dibit (stream position).
    #[cfg(any(feature = "voice", test))]
    start: u32,
}

impl Want {
    /// One dibit: its two bits, the first (the dibit's most significant) first.
    fn push(&mut self, d: u8) {
        let d = if self.inverted { d ^ 2 } else { d };
        for k in [1, 0] {
            if self.have < self.total {
                if (d >> k) & 1 != 0 {
                    self.b[(self.have / 8) as usize] |= 0x80 >> (self.have % 8);
                }
                self.have += 1;
            }
        }
    }
}

impl DmrRx {
    pub fn new(rate_hz: u32) -> Self {
        DmrRx {
            demod: u4fsk::Demodulator::new(u4fsk::RxConfig::dmr(rate_hz)),
            layer: DmrLayer {
                det: udmr::sync::SyncDetector::new(4),
                ring: [0; RING],
                conf: [0; RING],
                at: 0,
                dibits: 0,
                want: None,
                pdus: [[0; udmr::shortdata::PDU_BYTES]; udmr::shortdata::MAX_BLOCKS + 1],
                have: 0,
                need: 0,
                sure: 0,
                frames: 0,
                missed: 0,
                #[cfg(any(feature = "voice", test))]
                voice: None,
                #[cfg(any(feature = "voice", test))]
                emb_lc: [0; udmr::lc::EMBEDDED_LC_BYTES],
                #[cfg(any(feature = "voice", test))]
                emb_lc_state: 0,
            },
        }
    }

    /// The demodulator's estimate of how far the transmitter is from 4800 symbols/s, parts per million.
    pub fn clock_ppm(&self) -> i32 {
        self.demod.clock_ppm()
    }

    /// Bursts handed over since the slot got this decoder, and bursts that did not decode.
    pub fn counts(&self) -> (u32, u32) {
        (self.layer.frames, self.layer.missed)
    }
}

/// How much a frame type's own contents can prove about the polarity of a sync burst: the LSF's 16-bit CRC can, the
/// LICH's Golay code can less certainly, and a packet frame's and a BERT frame's contents cannot at all (their
/// checks come at the end of a packet, or never).
const fn strength(kind: um17::Sync) -> u8 {
    match kind {
        um17::Sync::Lsf => 2,
        um17::Sync::Stream => 1,
        um17::Sync::Packet | um17::Sync::Bert => 0,
    }
}

/// Whether a frame type carries a check of its own that can tell the two polarities of a sync burst apart.
const fn checked(kind: um17::Sync) -> bool {
    strength(kind) > 0
}

impl M17Layer {
    fn symbol(&mut self, s: u4fsk::Symbol, found: &mut impl FnMut(Found)) {
        let (first, second) = soft_bits(&s);
        self.bit(first, found);
        self.bit(second, found);
    }

    /// One bit through the sync search, or into the frame the sync announced.
    fn bit(&mut self, soft: um17::Soft, found: &mut impl FnMut(Found)) {
        self.win = (self.win << 1) | (soft > 0) as u16;
        match self.sync {
            Some(kind) => {
                self.soft[self.at as usize] = soft;
                self.sure += soft.unsigned_abs() as u32;
                self.at += 1;
                if self.at as usize == um17::PAYLOAD_BITS {
                    self.sync = None;
                    self.frame(kind, found);
                }
            }
            None => {
                if let Some(kind) = um17::Sync::of(self.win) {
                    self.sync = Some(kind);
                    self.at = 0;
                    self.sure = 0;
                }
            }
        }
    }

    /// A frame's 368 bits are in: read it in the polarity the last frame that could prove one arrived in — else in
    /// the one the specification fixes — and hand it over when its own check (a CRC, a Golay code) says it is real.
    ///
    /// One sync burst has two readings (Part I §1.6): `heard` in the fixed polarity, or the frame type an inverted
    /// baseband would leave in its place. A reading that fails its check is not handed over, so the two are tried in
    /// turn and the one that passes is the frame; only kinds whose contents are checked can be told apart that way.
    #[inline(never)]
    fn frame(&mut self, heard: um17::Sync, found: &mut impl FnMut(Found)) {
        let other = heard.inverted();
        // Which reading to try first. The polarity the last checked frame proved, when there is one; while there is
        // none, the reading whose contents can prove one best (an LSF's CRC before a stream frame's LICH before a
        // packet's or a BERT frame's nothing at all), and among equals the polarity the specification fixes.
        let (first, second) = match self.inverted {
            Some(true) => ((other, true), (heard, false)),
            Some(false) => ((heard, false), (other, true)),
            None if strength(other) > strength(heard) => ((other, true), (heard, false)),
            None => ((heard, false), (other, true)),
        };
        if self.read(first.0, first.1, found) {
            if checked(first.0) {
                self.inverted = Some(first.1);
            }
            return;
        }
        // The other reading, and it is the polarity that was wrong: a new transmission, or one that started before
        // this receiver was listening. A packet frame and a BERT frame are never re-read (see `checked`).
        if checked(second.0) && self.read(second.0, second.1, found) {
            self.inverted = Some(second.1);
            return;
        }
        self.missed += 1;
    }

    /// One reading of a frame: its contents decoded as `kind` with the baseband inverted or not, and handed over if
    /// they pass their own check. `false` when the check refuses them, with nothing handed over.
    #[inline(never)]
    fn read(&mut self, kind: um17::Sync, inverted: bool, found: &mut impl FnMut(Found)) -> bool {
        if inverted {
            self.flip();
        }
        let mut f = self.known();
        f.kind = M17Kind::of(kind);
        f.confidence = (self.sure / um17::PAYLOAD_BITS as u32).min(255) as u8;
        let read = match kind {
            um17::Sync::Lsf => match um17::Lsf::decode(&self.soft) {
                Some(l) => {
                    self.take_lsf(l, &mut f);
                    self.frames += 1;
                    found(Found::M17(&f));
                    true
                }
                None => false,
            },
            um17::Sync::Stream => match um17::StreamFrame::decode(&self.soft) {
                // The LICH counter runs 0 to 5 and no further (M17 spec Part I §2.8.1): anything else is a Golay
                // codeword that a wrong-polarity reading put together by chance, not a frame.
                Some((s, lich)) if (lich.count as usize) < um17::stream::CHUNKS as usize => {
                    f.number = s.number;
                    f.end = s.end;
                    f.lich = lich.count;
                    self.chunk(&lich, &mut f);
                    // Voice branch: the 16-byte payload of a voice (or voice+data) stream frame, after the LICH
                    // had its chance to complete a late listener's LSF (that is where data_type comes from).
                    // A stream frame before any LSF (ours or rebuilt from 6 LICH chunks) is a random Golay hit
                    // from noise: hand nothing over until the LSF is known.
                    if !self.have_lsf {
                        false
                    } else {
                        #[cfg(any(feature = "voice", test))]
                        {
                            if f.stream
                                && !f.encrypted
                                && matches!(f.data_type, um17::lsf::DATA_TYPE_VOICE | um17::lsf::DATA_TYPE_VOICE_DATA)
                            {
                                f.voice = Some(s.payload);
                            }
                        }
                        self.frames += 1;
                        found(Found::M17(&f));
                        true
                    }
                }
                _ => false,
            },
            // No per-frame check: `decode` always gives something back. The packet's CRC, once its last frame is
            // in, is what refuses a packet read the wrong way round (it is dropped, never handed over wrong), and
            // a frame in the middle of one is taken in the polarity the last checked frame proved.
            um17::Sync::Packet => match um17::packet::PacketFrame::decode(&self.soft) {
                Some(p) => {
                    match self.packet.push(&p) {
                        // A middle frame of a packet: nothing to hand over yet.
                        None => {}
                        Some(Ok(_)) => {
                            if let Some(t) = um17::sms::text(self.packet.data()) {
                                f.sms = SmsText::of(t.as_bytes());
                            }
                            self.frames += 1;
                            found(Found::M17(&f));
                        }
                        // A frame lost, or the packet's CRC failed: it is dropped, never handed over wrong.
                        Some(Err(_)) => self.missed += 1,
                    }
                    true
                }
                None => false,
            },
            // A bit error rate test: its sync is all this receiver reads of it. Like a stream frame before any
            // LSF, a BERT sync with no LSF is a random hit from noise (the confidence is high on loud noise too).
            um17::Sync::Bert => {
                if !self.have_lsf {
                    false
                } else {
                    self.frames += 1;
                    found(Found::M17(&f));
                    true
                }
            }
        };
        if inverted {
            self.flip();
        }
        read
    }

    /// The payload's polarity the other way round, in place: an inverted baseband turns the first bit of every
    /// symbol round, which is every even bit of a payload that starts on a symbol boundary (the sync burst is a
    /// whole number of symbols). The confidence of each bit stays where it was.
    fn flip(&mut self) {
        for s in self.soft.iter_mut().step_by(2) {
            *s = um17::randomizer::flip(*s);
        }
    }

    /// A finding's fields the last link set-up frame gives.
    fn known(&self) -> M17Frame {
        let mut f = NO_M17;
        if self.have_lsf {
            f.dst = Callsign::of(&self.lsf.dst);
            f.src = Callsign::of(&self.lsf.src);
            f.stream = self.lsf.kind.is_stream();
            f.data_type = self.lsf.kind.data_type;
            f.can = self.lsf.kind.can;
            f.encrypted = self.lsf.kind.encryption != um17::lsf::ENC_NONE;
        }
        f
    }

    /// A link set-up frame heard: what the frames after it are, and the message its META may carry.
    fn take_lsf(&mut self, l: um17::Lsf, f: &mut M17Frame) {
        self.lsf = l;
        self.have_lsf = true;
        f.dst = Callsign::of(&l.dst);
        f.src = Callsign::of(&l.src);
        f.stream = l.kind.is_stream();
        f.data_type = l.kind.data_type;
        f.can = l.kind.can;
        f.encrypted = l.kind.encryption != um17::lsf::ENC_NONE;
        if l.kind.meta() == um17::Meta::Text {
            if let Some(t) = self.sms.push(&l.meta) {
                f.sms = SmsText::of(t.as_bytes());
            }
        }
    }

    /// One chunk of the LSF out of a stream frame's LICH: the six of a superframe rebuild it, so a receiver that
    /// arrived late learns what it is listening to.
    fn chunk(&mut self, lich: &um17::Lich, f: &mut M17Frame) {
        // The counter is three bits and the LSF six chunks: a seventh would write past the end of the buffer.
        if lich.count >= um17::stream::CHUNKS {
            return;
        }
        let at = lich.count as usize * um17::stream::CHUNK_BITS;
        um17::bits::copy(&mut self.chunks, at, &lich.chunk, 0, um17::stream::CHUNK_BITS);
        self.seen |= 1 << lich.count;
        if self.seen == 0x3F {
            self.seen = 0;
            let bytes = self.chunks;
            if let Some(l) = um17::Lsf::from_bytes(&bytes) {
                self.take_lsf(l, f);
            }
        }
    }
}

impl DmrLayer {
    /// Put a dibit in the ring and through the sync search, and into the slot being collected.
    ///
    /// The search sees *every* dibit, collected slot or not: its bit positions are the stream's, and the slot
    /// that follows a burst starts from them.
    fn symbol(&mut self, s: u4fsk::Symbol, found: &mut impl FnMut(Found)) {
        let (first, second) = soft_bits(&s);
        let d = (((first > 0) as u8) << 1) | (second > 0) as u8;
        self.ring[self.at as usize] = d;
        self.conf[self.at as usize] = first.unsigned_abs() + second.unsigned_abs();
        self.at = self.at.wrapping_add(1) & ((RING - 1) as u8);
        self.dibits = self.dibits.saturating_add(1);
        let hit_first = self.det.push(first > 0);
        let hit_second = self.det.push(second > 0);
        // Both bits of every symbol go to the search: a hit on the first bit must not drop the second, or the
        // detector's bit alignment would slip by one for every later sync.
        let hit = hit_first.or(hit_second);
        #[cfg(any(feature = "voice", test))]
        let voice_due = self.want.is_none()
            && self.voice.is_some_and(|v| v.next_at == self.dibits.wrapping_sub(1));
        #[cfg(any(feature = "voice", test))]
        if voice_due {
            let v = self.voice.expect("a voice superframe in progress");
            let total = if v.kind.is_outbound() { udmr::SLOT_BITS as u16 } else { udmr::BURST_BITS as u16 };
            self.want = Some(Want {
                b: [0; udmr::SLOT_BYTES],
                have: 0,
                total,
                kind: v.kind,
                sync_errors: 0,
                inverted: v.inverted,
                embedded: true,
                start: v.next_at,
            });
            self.sure = 0;
        }
        if let Some(w) = &mut self.want {
            w.push(d);
            self.sure += first.unsigned_abs() as u32 + second.unsigned_abs() as u32;
            if w.have == w.total {
                let w = self.want.take().expect("a slot being collected");
                let confidence = (self.sure / w.total as u32).min(255) as u8;
                self.sure = 0;
                self.slot(&w, confidence, found);
            }
        } else if let Some(hit) = hit {
            self.start(&hit);
        }
    }

    /// The dibit at absolute index `j`, the newest being `dibits - 1`, and its confidence.
    fn get(&self, j: u32) -> (u8, u8) {
        let back = (self.dibits - 1 - j) as usize & (RING - 1);
        let i = (self.at as usize + RING - 1 - back) & (RING - 1);
        (self.ring[i], self.conf[i])
    }

    /// A sync found: the slot it centres starts in the ring, and the rest of it arrives from here.
    fn start(&mut self, hit: &udmr::sync::Hit) {
        // An outbound slot starts 132 bits before its sync (a 24-bit CACH, then the burst's 108); a mobile
        // station's burst 108, its 2,5 ms guard time no CACH at all.
        let out = hit.kind.is_outbound();
        let back: u64 = if out { 132 } else { 108 };
        let total = if out { udmr::SLOT_BITS as u16 } else { udmr::BURST_BITS as u16 };
        let sync = hit.at / 2;
        if hit.at < back || (self.dibits as u64) < sync + 24 {
            return; // the slot's start is older than the ring (the capture began inside it)
        }
        let mut w = Want {
            b: [0; udmr::SLOT_BYTES],
            have: 0,
            total,
            kind: hit.kind,
            sync_errors: hit.errors,
            inverted: hit.inverted,
            #[cfg(any(feature = "voice", test))]
            embedded: false,
            #[cfg(any(feature = "voice", test))]
            start: (sync - back / 2) as u32,
        };
        let mut sure = 0u32;
        for j in (sync - back / 2)..(sync + 24) {
            let (d, c) = self.get(j as u32);
            w.push(d);
            sure += c as u32;
        }
        self.sure = sure;
        self.want = Some(w);
    }

    /// A slot's bits are all in: the CACH's channel and the burst, then what the burst carries.
    #[inline(never)]
    fn slot(&mut self, w: &Want, confidence: u8, found: &mut impl FnMut(Found)) {
        #[cfg(any(feature = "voice", test))]
        self.advance_voice(w);
        if w.total as usize == udmr::SLOT_BITS {
            let Ok((slot, fixed)) = udmr::OutboundSlot::parse(udmr::Bits::new(&w.b, udmr::SLOT_BITS)) else {
                self.missed += 1;
                return;
            };
            let channel = match slot.cach.channel {
                udmr::TdmaChannel::One => 1,
                udmr::TdmaChannel::Two => 2,
            };
            self.burst(&slot.burst, channel, fixed, w, confidence, found);
        } else {
            let Ok(b) = udmr::Burst::from_bits(udmr::Bits::new(&w.b, udmr::BURST_BITS)) else {
                self.missed += 1;
                return;
            };
            self.burst(&b, 0, 0, w, confidence, found);
        }
    }

    /// Voice branch: a voice slot ended; schedule the next superframe burst (B..F, then wait for the next A sync).
    /// ETSI TS 102 361-1 §5.1.2.1: one burst per 60 ms TDMA frame on the same channel, 288 dibits after the last
    /// slot's start (144 dibits per outbound slot or burst+guard, two slots per frame).
    #[cfg(any(feature = "voice", test))]
    fn advance_voice(&mut self, w: &Want) {
        if !w.kind.is_voice() {
            return;
        }
        if !w.embedded {
            self.voice = Some(VoiceTrack {
                kind: w.kind,
                inverted: w.inverted,
                phase: 1,
                next_at: w.start.wrapping_add(288),
            });
        } else if let Some(t) = self.voice {
            self.voice = if t.phase >= 5 {
                None
            } else {
                Some(VoiceTrack { phase: t.phase + 1, next_at: w.start.wrapping_add(288), ..t })
            };
        }
    }

    /// Voice branch: collect the 32-bit embedded LC fragments of bursts B..E under their LCSS and decode the
    /// BPTC(128,72) block when the last arrives. The control lands in `f.lc` on that burst.
    #[cfg(any(feature = "voice", test))]
    fn embedded_lc(&mut self, b: &udmr::Burst, emb: udmr::Emb, f: &mut DmrFrame) {
        use udmr::Lcss;
        let bits = b.embedded();
        match emb.lcss {
            Lcss::First => {
                if bits.copy_to(&mut self.emb_lc[..4]).is_some() {
                    self.emb_lc_state = 1;
                }
            }
            Lcss::Continuation => {
                if (1..=2).contains(&self.emb_lc_state) {
                    let at = self.emb_lc_state as usize * 4;
                    if bits.copy_to(&mut self.emb_lc[at..at + 4]).is_some() {
                        self.emb_lc_state += 1;
                    }
                } else {
                    self.emb_lc_state = 0;
                }
            }
            Lcss::Last => {
                let have = self.emb_lc_state == 3;
                self.emb_lc_state = 0;
                if have && bits.copy_to(&mut self.emb_lc[12..16]).is_some() {
                    if let Ok((lc, fixed)) = udmr::lc::decode_embedded(udmr::Bits::full(&self.emb_lc)) {
                        f.lc = Some(lc);
                        f.fixed = f.fixed.saturating_add(fixed);
                    }
                }
            }
            Lcss::Single => self.emb_lc_state = 0,
        }
    }

    /// One burst: its colour code and data type from the Slot Type, then the payload's own check.
    #[inline(never)]
    fn burst(&mut self, b: &udmr::Burst, slot: u8, fixed: u8, w: &Want, confidence: u8, found: &mut impl FnMut(Found)) {
        let mut f = DmrFrame {
            sync: w.kind,
            cc: 0,
            slot,
            data: DmrData::Voice,
            fixed,
            sync_errors: w.sync_errors,
            confidence,
            #[cfg(any(feature = "voice", test))]
            voice: None,
            #[cfg(any(feature = "voice", test))]
            lc: None,
        };
        if w.kind.is_voice() {
            // A voice burst: the call is up, and its colour code is the EMB's.
            #[cfg(any(feature = "voice", test))]
            {
                if w.embedded {
                    // Bursts B..F carry embedded signalling where burst A has its voice sync. A sync pattern in
                    // this burst's centre means a data burst took the slot (end of call): refuse it.
                    if b.shape(2).is_some() {
                        self.missed += 1;
                        return;
                    }
                    if let Ok((emb, e)) = b.emb() {
                        f.cc = emb.cc;
                        f.fixed = f.fixed.saturating_add(e);
                        self.embedded_lc(b, emb, &mut f);
                    }
                }
                // Burst A's centre is the 48-bit voice sync, not an EMB: it carries no colour code (0 here).
                let v = b.vocoder();
                f.voice = Some(*v.raw());
            }
            #[cfg(not(any(feature = "voice", test)))]
            if let Ok((emb, e)) = b.emb() {
                f.cc = emb.cc;
                f.fixed = f.fixed.saturating_add(e);
            }
            self.frames += 1;
            found(Found::Dmr(&f));
            return;
        }
        let Ok((st, e)) = b.slot_type() else {
            self.missed += 1;
            return;
        };
        f.cc = st.cc;
        f.fixed = f.fixed.saturating_add(e);
        match st.data_type {
            udmr::DataType::Csbk => {
                let Ok(c) = udmr::Csbk::from_burst(b, None) else {
                    self.missed += 1;
                    return;
                };
                f.data = csbk(&c);
                self.frames += 1;
                found(Found::Dmr(&f));
            }
            dt @ (udmr::DataType::DataHeader | udmr::DataType::RateHalfData | udmr::DataType::RateOneData) => {
                self.message(b, dt, &mut f, found);
            }
            udmr::DataType::VoiceLcHeader | udmr::DataType::TerminatorWithLc => {
                #[cfg(any(feature = "voice", test))]
                {
                    let Ok((pdu, e)) = b.pdu() else {
                        self.missed += 1;
                        return;
                    };
                    f.fixed = f.fixed.saturating_add(e);
                    let Ok((lc, e)) = udmr::LinkControl::from_pdu(st.data_type, &pdu) else {
                        self.missed += 1;
                        return;
                    };
                    f.fixed = f.fixed.saturating_add(e);
                    f.lc = Some(lc);
                    f.data = DmrData::Other(st.data_type);
                    self.frames += 1;
                    found(Found::Dmr(&f));
                }
                #[cfg(not(any(feature = "voice", test)))]
                {
                    f.data = DmrData::Other(st.data_type);
                    self.frames += 1;
                    found(Found::Dmr(&f));
                }
            }
            dt => {
                f.data = DmrData::Other(dt);
                self.frames += 1;
                found(Found::Dmr(&f));
            }
        }
    }

    /// A short message: its header says how many blocks follow, and the last block's CRC checks the whole.
    #[inline(never)]
    fn message(&mut self, b: &udmr::Burst, dt: udmr::DataType, f: &mut DmrFrame, found: &mut impl FnMut(Found)) {
        let Ok((pdu, e)) = b.pdu() else {
            self.missed += 1;
            return;
        };
        f.fixed = f.fixed.saturating_add(e);
        if dt == udmr::DataType::DataHeader {
            let Ok(h) = udmr::shortdata::UdtHeader::parse(udmr::Bits::full(&pdu)) else {
                self.missed += 1;
                return;
            };
            self.pdus[0] = pdu;
            self.have = 1;
            self.need = h.appended.min(udmr::shortdata::MAX_BLOCKS as u8);
            // The header alone is not a message: it is handed over when its last block is in.
            return;
        }
        if self.have == 0 || self.have as usize > udmr::shortdata::MAX_BLOCKS {
            self.missed += 1; // a block with no header: the header was lost
            return;
        }
        self.pdus[self.have as usize] = pdu;
        self.have += 1;
        if self.have != self.need + 1 {
            return;
        }
        self.have = 0;
        let mut slices = [udmr::Bits::empty(); udmr::shortdata::MAX_BLOCKS + 1];
        for (i, p) in self.pdus.iter().enumerate().take(self.need as usize + 1) {
            slices[i] = udmr::Bits::full(p);
        }
        let Ok(m) = udmr::ShortData::parse(&slices[..self.need as usize + 1]) else {
            self.missed += 1;
            return;
        };
        // ISO 8859-1 to UTF-8 is two octets a character at the most.
        let mut text = [0u8; udmr::shortdata::MAX_DATA * 2];
        let n = m.text(&mut text).unwrap_or(0);
        f.data = DmrData::Sms { dest: m.header.dest, source: m.header.source, group: m.header.group, text: SmsText::of(&text[..n]) };
        self.frames += 1;
        found(Found::Dmr(f));
    }
}

/// A CSBK as a finding: its opcode and the two addresses it names.
fn csbk(c: &udmr::Csbk) -> DmrData {
    use udmr::Pdu;
    let (target, source, group) = match c.pdu {
        Pdu::UuVoiceRequest { target, source, .. } => (target, source, false),
        Pdu::UuVoiceAnswer { target, source, .. } => (target, source, false),
        Pdu::Preamble { group, target, source, .. } => (target, source, group),
        Pdu::BsOutboundActivation { bs, source } => (bs, source, true),
        Pdu::Nack { target, source, .. } => (target, source, false),
        Pdu::Unknown { .. } => (0, 0, false),
    };
    DmrData::Csbk { opcode: c.opcode().bits(), target, source, group }
}

/// The SSTV decoder's lines, to the slot's caller.
struct SstvOut<'f, F: FnMut(Found)>(&'f mut F);

impl<F: FnMut(Found)> usstv::Sink for SstvOut<'_, F> {
    fn start(&mut self, mode: &'static usstv::Mode) {
        (self.0)(Found::SstvStart(mode.vis));
    }
    fn line(&mut self, y: u16, px: &[u16; usstv::mode::WIDTH]) {
        (self.0)(Found::SstvLine(y, px));
    }
    fn end(&mut self, complete: bool) {
        (self.0)(Found::SstvEnd(complete));
    }
}

impl Decoder {
    pub fn afsk() -> Self {
        Decoder::Afsk(Afsk::new(uafsk::fsk::Config::new(RATE_HZ)))
    }


    pub fn dsc() -> Self {
        Decoder::Dsc(Dsc::new(uafsk::fsk::Config::new(RATE_HZ)))
    }

    pub fn sstv() -> Self {
        Decoder::Sstv(usstv::Decoder::new(RATE_HZ))
    }

    /// M17 (M17-1): the 4FSK modem and its frames.
    pub fn m17() -> Self {
        Decoder::M17(M17Rx::new(RATE_HZ))
    }

    /// DMR Tier II (DMR-1): the 4FSK modem and its bursts.
    pub fn dmr() -> Self {
        Decoder::Dmr(DmrRx::new(RATE_HZ))
    }

    /// Which screen has the slot now.
    pub fn claim(&self) -> Claim {
        match self {
            Decoder::Sstv(_) => Claim::Sstv,
            Decoder::Acars(_) => Claim::Acars,
            _ => Claim::None,
        }
    }

    /// Puts a new decoder in the slot: SSTV's or ACARS's while its screen has it (SSTV-1, ACARS-11), else `kind`. In a frame of its own:
    /// a decoder is built by value, as large as the slot, and built inline in the DSP task's poll it made that frame
    /// 12.9 KB on every poll, on top of what the DSP's interrupt preempts. Black faulted receiving SSTV (the stack ran
    /// into the statics, Nov 17, 2026); here the temporary (9.6 KB for SSTV's) is on the stack only while the slot
    /// changes, not on every block of audio.
    #[inline(never)]
    pub fn set(&mut self, claim: Claim, kind: crate::msg::DecoderKind) {
        use crate::msg::DecoderKind;
        *self = Decoder::Off; // the old one dropped first (nothing of it is kept)
        // ferrite#73: each kind built in a frame of its own, as large as that decoder: one frame for all held SSTV's
        // 11 KB for any change, APRS's on or off too, on top of whatever the DSP task's interrupt preempted.
        match (claim, kind) {
            (Claim::Sstv, _) => set_sstv(self),
            (Claim::Acars, _) => set_acars(self),
            (Claim::None, DecoderKind::Off) => {}
            (Claim::None, DecoderKind::Afsk) => set_afsk(self),
            (Claim::None, DecoderKind::Dsc) => set_dsc(self),
            (Claim::None, DecoderKind::M17) => set_m17(self),
            (Claim::None, DecoderKind::Dmr) => set_dmr(self),
        }
    }

    /// SSTV-2.5: a mode started by hand (its VIS code; 0 stops the picture being received).
    pub fn sstv_force(&mut self, vis: u8, mut found: impl FnMut(Found)) {
        if let Decoder::Sstv(d) = self {
            let mut out = SstvOut(&mut found);
            match usstv::Mode::by_vis(vis) {
                Some(m) => d.force(m, &mut out),
                None => d.stop(&mut out),
            }
        }
    }

    /// The AFSK demodulator's carrier detect: 1200-baud data heard now (APRS-56.4); false for the others.
    pub fn busy(&self) -> bool {
        matches!(self, Decoder::Afsk(d) if d.busy())
    }

    /// One block of audio. Each decoder in a frame of its own (ferrite#73): inline, the AFSK path that runs on
    /// every block while APRS listens carried SSTV's and ACARS's locals too, on the stack the DSP task's interrupt
    /// adds to whatever it preempts.
    #[inline]
    pub fn push(&mut self, block: &[i16], mut found: impl FnMut(Found)) {
        match self {
            Decoder::Off => {}
            Decoder::Afsk(d) => push_afsk(d, block, &mut found),
            Decoder::Dsc(d) => push_dsc(d, block, &mut found),
            Decoder::Sstv(d) => push_sstv(d, block, &mut found),
            Decoder::Acars(d) => push_acars(d, block, &mut found),
            Decoder::M17(d) => push_m17(d, block, &mut found),
            Decoder::Dmr(d) => push_dmr(d, block, &mut found),
        }
    }
}

#[inline(never)]
fn set_sstv(d: &mut Decoder) {
    *d = Decoder::sstv();
}

#[inline(never)]
fn set_m17(d: &mut Decoder) {
    debug_assert!(matches!(d, Decoder::Off));
    // SAFETY: `#[repr(C, u8)]` puts the tag in byte 0 and the payload at `align_of::<Decoder>()`. `set` dropped
    // the old decoder and left `Off`, whose drop glue is trivial; the tag is written first and the payload then
    // holds a valid `M17Rx`. Built in place: a `Decoder` temporary is 6 KB on the DSP task's stack (ferrite#73).
    unsafe {
        let p = (d as *mut Decoder).cast::<u8>();
        p.write(5);
        p.add(core::mem::align_of::<Decoder>()).cast::<M17Rx>().write(M17Rx::new(RATE_HZ));
    }
}

#[inline(never)]
fn set_dmr(d: &mut Decoder) {
    debug_assert!(matches!(d, Decoder::Off));
    // SAFETY: as in `set_m17`, with the DMR variant's tag.
    unsafe {
        let p = (d as *mut Decoder).cast::<u8>();
        p.write(6);
        p.add(core::mem::align_of::<Decoder>()).cast::<DmrRx>().write(DmrRx::new(RATE_HZ));
    }
}

#[inline(never)]
fn set_acars(d: &mut Decoder) {
    *d = Decoder::Acars(crate::acarsrx::Demod::new(RATE_HZ));
}

#[inline(never)]
fn set_afsk(d: &mut Decoder) {
    *d = Decoder::afsk();
}

#[inline(never)]
fn set_dsc(d: &mut Decoder) {
    *d = Decoder::dsc();
}

#[inline(never)]
fn push_afsk<F: FnMut(Found)>(d: &mut Afsk, block: &[i16], found: &mut F) {
    block.iter().for_each(|&x| d.push(x, |f| found(Found::Frame(f))));
    // The demodulator's one block buffer: handed over (the DSP task copies it into APRS_RX's slot, which a plain
    // frame's size already sets), then freed for the next tag.
    if let Some(b) = d.pending_fx25() {
        found(Found::Fx25(b));
        d.release_fx25();
    }
    if let Some(m) = d.take_miss() {
        found(Found::Miss(&m)); // a miss's window (32 bits) is longer than a block: one at most
    }
}

#[inline(never)]
fn push_dsc<F: FnMut(Found)>(d: &mut Dsc, block: &[i16], found: &mut F) {
    block.iter().for_each(|&x| d.push(x, |c| found(Found::Call(c))));
}

#[inline(never)]
fn push_sstv<F: FnMut(Found)>(d: &mut usstv::Decoder, block: &[i16], found: &mut F) {
    d.feed(block, &mut SstvOut(found));
}

#[inline(never)]
fn push_acars<F: FnMut(Found)>(d: &mut crate::acarsrx::Demod, block: &[i16], found: &mut F) {
    d.feed(block, |f| found(Found::Acars(f)));
}

/// M17-1: one block of audio through the modem and into the frame layer. The demodulator and the layer are
/// borrowed apart: `push_each` holds its own half while the closure takes the other.
#[inline(never)]
fn push_m17<F: FnMut(Found)>(d: &mut M17Rx, block: &[i16], found: &mut F) {
    let M17Rx { demod, layer } = d;
    demod.push_each(block, |s| layer.symbol(s, found));
}

/// DMR-1: the same for DMR's bursts.
#[inline(never)]
fn push_dmr<F: FnMut(Found)>(d: &mut DmrRx, block: &[i16], found: &mut F) {
    let DmrRx { demod, layer } = d;
    demod.push_each(block, |s| layer.symbol(s, found));
}

const _: () = assert!(core::mem::size_of::<Decoder>() <= BUDGET);

/// A pager message's characters kept (DEC-4.5): the event log keeps a long page in up to four records of 64.
pub const PAGE_TEXT: usize = 240;
/// What ends a page cut at [`PAGE_TEXT`] (DEC-4.5), in place of the last three characters kept.
pub const PAGE_CUT: &[u8; 3] = b"...";
/// The largest capcode: POCSAG addresses are 21 bits.
pub const CAPCODE_MAX: u32 = (1 << 21) - 1;

/// A decoded page, crossing from the Radio task to the UI task (DEC-4, DEC-7): 248 bytes, two at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    /// The 21-bit address (capcode).
    pub capcode: u32,
    pub baud: u16,
    /// Function bits, 0-3.
    pub function: u8,
    /// Read as numeric characters (else 7-bit text).
    pub numeric: bool,
    pub len: u8,
    pub text: [u8; PAGE_TEXT],
}

impl Page {
    /// A message's text, read the way it most likely is (DEC-4.1): as 7-bit characters when nine in ten of them are
    /// printable (the padding senders end with, NUL, ETX and EOT, left out), else as numeric digits. Function 0 is
    /// numeric by convention, so there a clean digit reading (digits, space, '-' and '.' only) still wins; but many
    /// networks send text on function 0 too (fire and CAD pages, the sigid test pages), and going by the function
    /// bits alone showed those as digits and U, [ and ]. A tone-only page has no text.
    pub fn from(m: &upocsag::Message) -> Page {
        let mut p = Page { capcode: m.address, baud: m.baud, function: m.function, numeric: false, len: 0, text: [0; PAGE_TEXT] };
        let (mut n, mut ok, mut pad) = (0usize, 0usize, 0usize);
        for c in m.alpha() {
            n += 1;
            let printable = (0x20..0x7F).contains(&c);
            ok += printable as usize;
            pad = if matches!(c, 0 | 3 | 4) { pad + 1 } else { 0 };
        }
        let n = n - pad.min(n); // the trailing padding isn't the message
        let digits = m.numeric().filter(|&c| c != b' ').all(|c| c.is_ascii_digit() || c == b'-' || c == b'.');
        let text = n > 0 && ok * 10 >= n * 9;
        // DEC-4.5: a character past PAGE_TEXT, other than the spaces numeric pages end padded with, means a cut
        let mut cut = false;
        let mut put = |c: u8| {
            if (p.len as usize) < PAGE_TEXT {
                p.text[p.len as usize] = c;
                p.len += 1;
            } else {
                cut |= c != b' ';
            }
        };
        // function 0 is numeric by convention: text only when the digits aren't clean; the others text first
        if text && (m.function != 0 || !digits) {
            m.alpha().filter(|c| (0x20..0x7F).contains(c)).for_each(&mut put);
        } else {
            p.numeric = true;
            m.numeric().for_each(&mut put);
        }
        if cut {
            p.text[PAGE_TEXT - PAGE_CUT.len()..].copy_from_slice(PAGE_CUT);
        }
        while p.len > 0 && p.text[p.len as usize - 1] == b' ' {
            p.len -= 1; // numeric pages end padded with spaces
        }
        p
    }

    pub fn text(&self) -> &[u8] {
        &self.text[..self.len as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page through the codec and back, as both kinds.
    #[test]
    fn page_text() {
        extern crate std;
        use std::vec::Vec;
        for (function, content, want, numeric) in [
            (3, upocsag::encode::Content::Alpha(b"STN 4 RESPOND HWY 417"), &b"STN 4 RESPOND HWY 417"[..], false),
            (0, upocsag::encode::Content::Numeric(b"5551234"), &b"5551234"[..], true),
            (0, upocsag::encode::Content::Numeric(b"0151-234.56"), &b"0151-234.56"[..], true),
            // DEC-4.1: text on function 0, as fire and CAD networks send it
            (0, upocsag::encode::Content::Alpha(b"STN 4 RESPOND HWY 417"), &b"STN 4 RESPOND HWY 417"[..], false),
            (0, upocsag::encode::Content::Alpha(b"THE QUICK BROWN FOX\x04\0\0"), &b"THE QUICK BROWN FOX"[..], false),
            // a short text page on function 3 stays text even where its digit reading would be clean
            (3, upocsag::encode::Content::Alpha(b"OK"), &b"OK"[..], false),
        ] {
            let mut words = Vec::new();
            upocsag::encode::encode(1_234_567, function, content, |w| words.push(w));
            let mut d: upocsag::decode::Decoder = upocsag::decode::Decoder::new();
            d.baud = 1200;
            let mut got = None;
            for w in words {
                if w == upocsag::SYNC {
                    d.sync(); // a batch starts
                } else {
                    d.word(w, |m| got = Some(Page::from(m)));
                }
            }
            d.end(|m| got = got.or(Some(Page::from(m))));
            let p = got.expect("decoded");
            assert_eq!((p.capcode, p.function, p.baud, p.numeric), (1_234_567, function, 1200, numeric));
            assert_eq!(p.text(), want);
        }
    }

    /// DEC-4.1: the recordings' text pages sent on function 0 (the sigid test page, a CAD fire page) show as text,
    /// as multimon-ng's alpha reading has them, through the same path the radio takes (upocsag's receiver, then
    /// [`Page::from`]). A missing recording is skipped.
    #[test]
    fn recorded_function_0_text_pages_read_as_text() {
        extern crate std;
        use std::vec::Vec;
        for (name, want) in [("sigid_1200", &b"THE QUICK BROWN FOX JUMPS OVER THE LAZY DOG 1234567890"[..]), ("sigid_1200_variant", b"FROM: sducad@fire.ca.gov")] {
            let Some(path) = ferrite_fuzzkit::testdata_file(&std::format!("pocsag/{name}.9600.wav")) else { continue };
            let (samples, rate) = ferrite_fuzzkit::read_wav(&path).expect("a wav");
            let mut rx: upocsag::Receiver = upocsag::Receiver::new(rate);
            let mut pages = Vec::new();
            for x in samples {
                rx.push(x, |m| pages.push(Page::from(m)));
            }
            rx.flush(|m| pages.push(Page::from(m)));
            let p = pages.iter().find(|p| p.function == 0 && p.len > 0).unwrap_or_else(|| panic!("{name}: a function 0 page"));
            assert!(!p.numeric && p.text().starts_with(want), "{name}: {:?}", std::string::String::from_utf8_lossy(p.text()));
        }
    }

    #[test]
    fn slot_size() {
        let n = core::mem::size_of::<Decoder>();
        std::println!("decoder slot: {n} B");
        assert!(n <= BUDGET);
    }

    /// The in-place M17/DMR set-up (ferrite#73): the variant tag is at byte 0 and the payload starts at the
    /// enum's alignment, as `set_m17`/`set_dmr` assume.
    #[test]
    fn in_place_digi_decoders() {
        let d = Decoder::m17();
        let base = &d as *const Decoder as *const u8;
        if let Decoder::M17(rx) = &d {
            assert_eq!(rx as *const M17Rx as usize - base as usize, core::mem::align_of::<Decoder>());
        } else {
            panic!("m17 variant");
        }
        assert_eq!(unsafe { *base }, 5);
        let d = Decoder::dmr();
        let base = &d as *const Decoder as *const u8;
        if let Decoder::Dmr(rx) = &d {
            assert_eq!(rx as *const DmrRx as usize - base as usize, core::mem::align_of::<Decoder>());
        } else {
            panic!("dmr variant");
        }
        assert_eq!(unsafe { *base }, 6);
        let mut slot = Decoder::Off;
        slot.set(Claim::None, crate::msg::DecoderKind::M17);
        assert!(matches!(slot, Decoder::M17(_)));
        slot.set(Claim::None, crate::msg::DecoderKind::Dmr);
        assert!(matches!(slot, Decoder::Dmr(_)));
    }

    /// The other slots: Off takes audio and does nothing; DSC and AFSK decode nothing from silence.
    #[test]
    fn other_slots_on_silence() {
        let mut hits = 0;
        for mut d in [Decoder::Off, Decoder::dsc(), Decoder::afsk()] {
            d.push(&[0; 2400], |_| hits += 1);
        }
        assert_eq!(hits, 0);
    }

    /// A page of `content` through the codec and back, with the radio's decoder buffer ([`crate::pagerrx::PAGE_BYTES`]).
    fn round_trip(function: u8, content: upocsag::encode::Content) -> Page {
        extern crate std;
        use std::vec::Vec;
        let mut words = Vec::new();
        upocsag::encode::encode(42, function, content, |w| words.push(w));
        let mut d: upocsag::decode::Decoder<{ crate::pagerrx::PAGE_BYTES }> = upocsag::decode::Decoder::new();
        d.baud = 1200;
        let mut got = None;
        for w in words {
            if w == upocsag::SYNC {
                d.sync();
            } else {
                d.word(w, |m| got = Some(Page::from(m)));
            }
        }
        d.end(|m| got = got.or(Some(Page::from(m))));
        got.expect("decoded")
    }

    /// DEC-4.5: text pages of 64, 65, 150 and 240 characters are kept whole, through the radio's decoder buffer.
    #[test]
    fn dec_4_5_long_pages_kept_whole() {
        extern crate std;
        use std::vec::Vec;
        for n in [64usize, 65, 150, 240] {
            let text: Vec<u8> = (0..n).map(|i| if i % 7 == 6 && i + 1 < n { b' ' } else { b'A' + (i % 26) as u8 }).collect();
            let p = round_trip(3, upocsag::encode::Content::Alpha(&text));
            assert!(!p.numeric);
            assert_eq!(p.text(), &text[..], "{n} characters");
        }
    }

    /// DEC-4.5: a page longer than [`PAGE_TEXT`] keeps its first 237 characters and ends "...", text or numeric;
    /// a numeric page of exactly 240 digits is whole (its padding spaces past the end are no cut).
    #[test]
    fn dec_4_5_page_past_240_cut_and_marked() {
        extern crate std;
        use std::vec::Vec;
        let text: Vec<u8> = (0..300usize).map(|i| b'A' + (i % 26) as u8).collect();
        let p = round_trip(3, upocsag::encode::Content::Alpha(&text));
        assert_eq!(p.len as usize, PAGE_TEXT);
        assert_eq!(&p.text()[..PAGE_TEXT - 3], &text[..PAGE_TEXT - 3]);
        assert!(p.text().ends_with(PAGE_CUT));
        let digits: Vec<u8> = (0..300usize).map(|i| b'0' + (i % 10) as u8).collect();
        let p = round_trip(0, upocsag::encode::Content::Numeric(&digits));
        assert!(p.numeric && p.text().ends_with(PAGE_CUT) && p.text().starts_with(&digits[..PAGE_TEXT - 3]));
        let p = round_trip(0, upocsag::encode::Content::Numeric(&digits[..PAGE_TEXT]));
        assert_eq!(p.text(), &digits[..PAGE_TEXT]);
    }
}
