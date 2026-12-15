//! Voice Link Control: the 72-bit Full Link Control PDU, its two 96-bit on-air forms (Voice LC Header and
//! Terminator with LC) and its protected embedded form across a voice superframe.
//!
//! A Full Link Control (FLC) is nine octets (72 bits): the first octet holds the protect and reserved bits and the
//! six-bit Full Link Control Opcode (FLCO), the second the Feature Set ID, the third the service options, and the
//! last six the 24-bit destination and source addresses, most significant octet first. In a Voice LC Header or a
//! Terminator with LC data burst the nine octets are followed by three octets of Reed-Solomon (12,9) parity, each
//! XOR-ed with the context's seed (0x96 for the Voice LC Header, 0x99 for the Terminator). The 96 bits travel
//! through BPTC(196,96) in a data burst whose Slot Type says which of the two it is.
//!
//! The same nine octets are also carried four times over in the embedded signalling field of voice bursts B to E:
//! 72 FLC bits plus a five-bit checksum (the sum of the nine octets modulo 31) are laid in a 7 x 16 matrix whose
//! rows are Hamming (16,11,4) code words, whose eighth row is column parity, and which is transmitted column by
//! column as 128 bits, 32 bits in each of bursts B, C, D and E with LCSS First, Continuation, Continuation and
//! Last. Burst F carries no LC fragment (LCSS Single with a zero field).
//!
//! ETSI TS 102 361-1 §9.1.6 (Full Link Control), §9.3.11 (table 9.28, FLCO), §B.2.1 (variable-length BPTC for
//! embedded signalling), §B.3.11 (5-bit checksum), §B.3.12 (table B.21, masks) and §6.1,
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`;
//! PDU layouts: ETSI TS 102 361-2 §7.1.1 (tables 7.1 and 7.2),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.

use crate::bits::{BitBuf, Bits};
use crate::burst::{Burst, OutboundSlot};
use crate::cach::{Cach, Lcss};
use crate::emb::Emb;
use crate::hamming::H1611;
use crate::rs;
use crate::slot::{DataType, SlotType};
use crate::sync::Kind;
use crate::Error;
use crate::{BURST_BITS, EMBEDDED_BITS, VOCODER_BITS};

/// Bits in the 72-bit Full Link Control information field (nine octets).
pub const LC_BITS: usize = 72;

/// Octets in the Full Link Control information field.
pub const LC_BYTES: usize = LC_BITS / 8;

/// Bits in a Voice LC Header or Terminator with LC PDU: nine information octets and three RS(12,9) parity octets.
pub const LC_CODE_BITS: usize = 96;

/// Octets in a full Link Control code word (information and parity).
pub const LC_CODE_BYTES: usize = LC_CODE_BITS / 8;

/// Bits of a voice superframe's embedded LC block, BPTC(128,72).
pub const EMBEDDED_LC_BITS: usize = 128;

/// Octets the 128-bit embedded LC block fills.
pub const EMBEDDED_LC_BYTES: usize = EMBEDDED_LC_BITS / 8;

/// Bits of one embedded LC fragment: the 32-bit field in the centre of bursts B to E.
pub const EMBEDDED_FRAGMENT_BITS: usize = 32;

/// Fragments one embedded LC is split into (bursts B, C, D and E).
pub const EMBEDDED_FRAGMENTS: usize = 4;

/// Full Link Control Opcode: Group Voice Channel User.
/// ETSI TS 102 361-2 annex B.1 (table B.1), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.
pub const FLCO_GROUP_VOICE: u8 = 0x00;

/// Full Link Control Opcode: Unit to Unit Voice Channel User.
/// ETSI TS 102 361-2 annex B.1 (table B.1), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.
pub const FLCO_UNIT_VOICE: u8 = 0x03;

/// Full Link Control Opcode: Terminator with LC.
/// ETSI TS 102 361-2 annex B.1 (table B.1), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`.
pub const FLCO_TERMINATOR: u8 = 0x30;

/// The byte XOR-ed into each RS(12,9) parity octet of a Voice LC Header PDU.
pub const RS_MASK_VOICE_LC_HEADER: u8 = 0x96;

/// The byte XOR-ed into each RS(12,9) parity octet of a Terminator with LC PDU.
pub const RS_MASK_TERMINATOR: u8 = 0x99;

/// Octets of vocoder payload a voice burst carries: three 9-byte AMBE+2 frames.
pub const VOCODER_BURST_BYTES: usize = VOCODER_BITS / 8;

/// Voice frames in one burst.
pub const FRAMES_PER_BURST: usize = VOCODER_BURST_BYTES / crate::ambe::FRAME_BYTES;

/// Bursts in a voice superframe (A to F).
pub const BURSTS_PER_SUPERFRAME: usize = 6;

/// Voice frames in one superframe: 6 bursts of 3 frames.
pub const FRAMES_PER_SUPERFRAME: usize = BURSTS_PER_SUPERFRAME * FRAMES_PER_BURST;

/// A Full Link Control: the nine-octet PDU that names a DMR voice call or ends it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LinkControl {
    /// The six-bit Full Link Control Opcode (bits 5..0 of the first octet). The protect and reserved bits above it
    /// are sent as zero and ignored on receive.
    pub flco: u8,
    /// Feature Set ID; 0 is the standardised feature set.
    pub fid: u8,
    /// Service options octet.
    pub service_options: u8,
    /// Destination address: talkgroup for a group call, called unit for a unit-to-unit call.
    pub dest: u32,
    /// Source address (the calling unit).
    pub source: u32,
}

impl LinkControl {
    /// A Group Voice Channel User control (FLCO 0x00).
    pub const fn group(dest: u32, source: u32) -> Self {
        LinkControl {
            flco: FLCO_GROUP_VOICE,
            fid: 0,
            service_options: 0,
            dest: dest & 0x00FF_FFFF,
            source: source & 0x00FF_FFFF,
        }
    }

    /// A Unit to Unit Voice Channel User control (FLCO 0x03).
    pub const fn unit(dest: u32, source: u32) -> Self {
        LinkControl {
            flco: FLCO_UNIT_VOICE,
            fid: 0,
            service_options: 0,
            dest: dest & 0x00FF_FFFF,
            source: source & 0x00FF_FFFF,
        }
    }

    /// The same control with its service options octet set.
    pub const fn with_service(self, service_options: u8) -> Self {
        LinkControl {
            service_options,
            ..self
        }
    }

    /// The Terminator with LC control for this call: FLCO 0x30 with the same addresses and service options.
    pub const fn terminator(self) -> Self {
        LinkControl {
            flco: FLCO_TERMINATOR,
            ..self
        }
    }

    /// Whether this is a Group Voice Channel User control.
    pub const fn is_group(&self) -> bool {
        self.flco == FLCO_GROUP_VOICE
    }

    /// Whether this is a Unit to Unit Voice Channel User control.
    pub const fn is_unit(&self) -> bool {
        self.flco == FLCO_UNIT_VOICE
    }

    /// Whether this is a Terminator with LC control.
    pub const fn is_terminator(&self) -> bool {
        self.flco == FLCO_TERMINATOR
    }

    /// The nine information octets, most significant bit first.
    pub fn info_bytes(&self) -> [u8; LC_BYTES] {
        let d = self.dest & 0x00FF_FFFF;
        let s = self.source & 0x00FF_FFFF;
        [
            self.flco & 0x3F,
            self.fid,
            self.service_options,
            (d >> 16) as u8,
            (d >> 8) as u8,
            d as u8,
            (s >> 16) as u8,
            (s >> 8) as u8,
            s as u8,
        ]
    }

    /// Read a control from its nine information octets.
    pub fn from_info_bytes(b: &[u8; LC_BYTES]) -> Self {
        LinkControl {
            flco: b[0] & 0x3F,
            fid: b[1],
            service_options: b[2],
            dest: ((b[3] as u32) << 16) | ((b[4] as u32) << 8) | b[5] as u32,
            source: ((b[6] as u32) << 16) | ((b[7] as u32) << 8) | b[8] as u32,
        }
    }

    /// The 72 information bits, most significant bit first.
    pub fn info_bits(&self) -> BitBuf<LC_BYTES> {
        packed(&self.info_bytes())
    }

    /// The 96-bit full Link Control code word, parity XOR-ed with `mask`: information, then RS(12,9) parity.
    pub fn code_bytes(&self, mask: u8) -> [u8; LC_CODE_BYTES] {
        let info = self.info_bytes();
        let mut c = rs::codeword(&info);
        for b in c.iter_mut().skip(LC_BYTES) {
            *b ^= mask;
        }
        c
    }

    /// The 96 bits of a Voice LC Header with its RS(12,9) parity masked by [`RS_MASK_VOICE_LC_HEADER`].
    pub fn header_bits(&self) -> BitBuf<LC_CODE_BYTES> {
        packed(&self.code_bytes(RS_MASK_VOICE_LC_HEADER))
    }

    /// The 96 bits of a Terminator with LC, its RS(12,9) parity masked by [`RS_MASK_TERMINATOR`].
    pub fn terminator_bits(&self) -> BitBuf<LC_CODE_BYTES> {
        packed(&self.code_bytes(RS_MASK_TERMINATOR))
    }

    /// The 12 octets of [`LinkControl::header_bits`].
    pub fn header_bytes(&self) -> [u8; LC_CODE_BYTES] {
        self.code_bytes(RS_MASK_VOICE_LC_HEADER)
    }

    /// The 12 octets of [`LinkControl::terminator_bits`].
    pub fn terminator_bytes(&self) -> [u8; LC_CODE_BYTES] {
        self.code_bytes(RS_MASK_TERMINATOR)
    }

    fn parse_code(bits: Bits<'_>, mask: u8) -> Result<(Self, u8), Error> {
        if bits.len() != LC_CODE_BITS {
            return Err(Error::Length);
        }
        let mut c = [0u8; LC_CODE_BYTES];
        bits.copy_to(&mut c).ok_or(Error::Length)?;
        for b in c.iter_mut().skip(LC_BYTES) {
            *b ^= mask;
        }
        let fixed = rs::decode(&mut c)?;
        let mut info = [0u8; LC_BYTES];
        info.copy_from_slice(&c[..LC_BYTES]);
        Ok((LinkControl::from_info_bytes(&info), fixed))
    }

    /// Read a Voice LC Header code word (96 bits): the control and how many octets RS(12,9) repaired.
    pub fn parse_header(bits: Bits<'_>) -> Result<(Self, u8), Error> {
        Self::parse_code(bits, RS_MASK_VOICE_LC_HEADER)
    }

    /// Read a Terminator with LC code word (96 bits): the control and how many octets RS(12,9) repaired.
    pub fn parse_terminator(bits: Bits<'_>) -> Result<(Self, u8), Error> {
        Self::parse_code(bits, RS_MASK_TERMINATOR)
    }

    /// Read the full Link Control from a 96-bit PDU of the given data type (Voice LC Header or Terminator).
    /// Returns the control and how many octets RS(12,9) repaired; the caller's BPTC report is separate.
    pub fn from_pdu(data_type: DataType, pdu: &[u8; LC_CODE_BYTES]) -> Result<(Self, u8), Error> {
        match data_type {
            DataType::VoiceLcHeader => Self::parse_header(Bits::full(pdu)),
            DataType::TerminatorWithLc => Self::parse_terminator(Bits::full(pdu)),
            _ => Err(Error::Mismatch),
        }
    }

    /// A data burst carrying this control as a Voice LC Header: Slot Type `cc` with data type VoiceLcHeader,
    /// BPTC(196,96) over the 96-bit code word and the given data sync in the centre.
    pub fn header_burst(&self, cc: u8, kind: Kind) -> Result<Burst, Error> {
        let code = self.header_bytes();
        Burst::data_pdu(&code, &SlotType::new(cc, DataType::VoiceLcHeader), kind)
    }

    /// A data burst carrying this control as a Terminator with LC.
    pub fn terminator_burst(&self, cc: u8, kind: Kind) -> Result<Burst, Error> {
        let code = self.terminator_bytes();
        Burst::data_pdu(&code, &SlotType::new(cc, DataType::TerminatorWithLc), kind)
    }

    /// Read a Link Control out of a data burst of type `data_type`: checks the Slot Type and its colour code is
    /// left to the caller. Returns the control and the bits repaired by BPTC and RS(12,9) together.
    pub fn from_burst(burst: &Burst, data_type: DataType) -> Result<(Self, u8), Error> {
        let (slot, _) = burst.slot_type()?;
        if slot.data_type != data_type {
            return Err(Error::Mismatch);
        }
        let (pdu, bptc_fixed) = burst.pdu()?;
        let (lc, rs_fixed) = Self::from_pdu(data_type, &pdu)?;
        Ok((lc, bptc_fixed.saturating_add(rs_fixed)))
    }
}

/// The five-bit checksum of the nine FLC octets: their sum modulo 31.
/// ETSI TS 102 361-1 §B.3.11, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub fn checksum5(info: &[u8; LC_BYTES]) -> u8 {
    let sum: u32 = info.iter().map(|&b| b as u32).sum();
    (sum % 31) as u8
}

/// Encode a Link Control into the 128-bit embedded LC block: the 72 FLC bits and 5-bit checksum, a 7 x 16
/// matrix of Hamming (16,11,4) rows with column parity in its eighth row, transmitted column by column.
/// ETSI TS 102 361-1 §B.2.1 and §B.3.11, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[allow(clippy::needless_range_loop)]
pub fn encode_embedded(lc: &LinkControl) -> BitBuf<EMBEDDED_LC_BYTES> {
    let info = lc.info_bytes();
    let cs = checksum5(&info);
    let mut m = [[false; 16]; 8];
    let mut bit = 0usize;
    for (row, row_bits) in m.iter_mut().enumerate().take(7) {
        let data_cols = if row < 2 { 11 } else { 10 };
        for col in 0..data_cols {
            row_bits[col] = bit_of(&info, bit);
            bit += 1;
        }
        if row >= 2 {
            // Rows 2..6, column 10: checksum bits CS(4) down to CS(0).
            row_bits[10] = (cs >> (6 - row)) & 1 != 0;
        }
    }
    debug_assert_eq!(bit, LC_BITS);
    for row in 0..7 {
        let mut d = 0u32;
        for &v in m[row].iter().take(11) {
            d = (d << 1) | v as u32;
        }
        let cw = H1611.encode(d);
        for (col, v) in m[row].iter_mut().enumerate() {
            *v = (cw >> (15 - col)) & 1 != 0;
        }
    }
    for col in 0..16 {
        let mut p = false;
        for row in 0..7 {
            p ^= m[row][col];
        }
        m[7][col] = p;
    }
    let mut out = BitBuf::new();
    for col in 0..16 {
        for row in m.iter() {
            out.push(row[col]);
        }
    }
    out
}

/// Decode a 128-bit embedded LC block: the control and how many bits Hamming (16,11,4) repaired. The column
/// parity and the five-bit checksum are checked; a failure is refused, never guessed.
#[allow(clippy::needless_range_loop)]
pub fn decode_embedded(bits: Bits<'_>) -> Result<(LinkControl, u8), Error> {
    if bits.len() != EMBEDDED_LC_BITS {
        return Err(Error::Length);
    }
    let mut m = [[false; 16]; 8];
    for col in 0..16 {
        for row in 0..8 {
            m[row][col] = bits.get(col * 8 + row);
        }
    }
    let mut fixed = 0u8;
    for row in m.iter_mut().take(7) {
        let mut w = 0u32;
        for &v in row.iter() {
            w = (w << 1) | v as u32;
        }
        if H1611.syndrome(w) != 0 {
            if !H1611.fix(&mut w) || H1611.syndrome(w) != 0 {
                return Err(Error::Fec);
            }
            fixed = fixed.saturating_add(1);
        }
        for (col, v) in row.iter_mut().enumerate() {
            *v = (w >> (15 - col)) & 1 != 0;
        }
    }
    for col in 0..16 {
        let mut p = false;
        for row in 0..8 {
            p ^= m[row][col];
        }
        if p {
            return Err(Error::Fec);
        }
    }
    let mut info = [0u8; LC_BYTES];
    let mut bit = 0usize;
    for (row, row_bits) in m.iter().enumerate().take(7) {
        let data_cols = if row < 2 { 11 } else { 10 };
        for &v in row_bits.iter().take(data_cols) {
            if v {
                info[bit / 8] |= 0x80 >> (bit % 8);
            }
            bit += 1;
        }
    }
    debug_assert_eq!(bit, LC_BITS);
    let mut cs = 0u8;
    for row in 2..7 {
        cs = (cs << 1) | m[row][10] as u8;
    }
    if cs != checksum5(&info) {
        return Err(Error::Crc);
    }
    Ok((LinkControl::from_info_bytes(&info), fixed))
}

fn bit_of(bytes: &[u8; LC_BYTES], i: usize) -> bool {
    (bytes[i / 8] >> (7 - (i % 8))) & 1 != 0
}

/// A bit buffer holding all of `bytes`, most significant bit first.
fn packed<const N: usize>(bytes: &[u8; N]) -> BitBuf<N> {
    let mut out = BitBuf::new();
    out.push_slice(Bits::full(bytes));
    out
}

/// One voice superframe: six voice bursts A to F carrying 18 AMBE+2 frames and the call's Link Control.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct VoiceSuperframe {
    /// Busts A through F in transmission order.
    pub bursts: [Burst; BURSTS_PER_SUPERFRAME],
}

impl VoiceSuperframe {
    /// Build the six bursts of a voice superframe from 18 nine-byte AMBE+2 frames (three per burst, burst A first
    /// through burst F), the call's Link Control, colour code `cc` and voice sync `kind` (BS or MS).
    ///
    /// Burst A carries the voice sync, bursts B to E carry the four embedded LC fragments with LCSS First,
    /// Continuation, Continuation and Last and burst F carries embedded signalling with no LC fragment (LCSS
    /// Single and a zero 32-bit field). Every burst carries its three AMBE frames in the 216 vocoder bits.
    pub fn new(
        frames: &[[u8; crate::ambe::FRAME_BYTES]; FRAMES_PER_SUPERFRAME],
        lc: &LinkControl,
        cc: u8,
        kind: Kind,
    ) -> Result<Self, Error> {
        if !kind.is_voice() {
            return Err(Error::Mismatch);
        }
        let embedded = encode_embedded(lc);
        let lcss = [Lcss::First, Lcss::Continuation, Lcss::Continuation, Lcss::Last];
        let mut out: [Option<Burst>; BURSTS_PER_SUPERFRAME] = [None, None, None, None, None, None];
        for (b, slot) in out.iter_mut().enumerate() {
            let mut payload = [0u8; VOCODER_BURST_BYTES];
            for i in 0..FRAMES_PER_BURST {
                payload[i * crate::ambe::FRAME_BYTES..(i + 1) * crate::ambe::FRAME_BYTES]
                    .copy_from_slice(&frames[b * FRAMES_PER_BURST + i]);
            }
            let burst = if b == 0 {
                Burst::voice_with_sync(Bits::full(&payload), kind)?
            } else if b <= EMBEDDED_FRAGMENTS {
                let emb = Emb::new(cc, lcss[b - 1]);
                let frag = embedded
                    .bits()
                    .slice((b - 1) * EMBEDDED_FRAGMENT_BITS, EMBEDDED_FRAGMENT_BITS)
                    .ok_or(Error::Length)?;
                Burst::voice_with_emb(Bits::full(&payload), &emb, frag)?
            } else {
                let emb = Emb::new(cc, Lcss::Single);
                let zero = [0u8; EMBEDDED_FRAGMENT_BITS / 8];
                Burst::voice_with_emb(Bits::full(&payload), &emb, Bits::full(&zero))?
            };
            *slot = Some(burst);
        }
        let bursts = [
            out[0].take().ok_or(Error::Length)?,
            out[1].take().ok_or(Error::Length)?,
            out[2].take().ok_or(Error::Length)?,
            out[3].take().ok_or(Error::Length)?,
            out[4].take().ok_or(Error::Length)?,
            out[5].take().ok_or(Error::Length)?,
        ];
        Ok(VoiceSuperframe { bursts })
    }

    /// The six bursts of an MS voice superframe (voice sync Kind::MsVoice).
    pub fn ms(
        frames: &[[u8; crate::ambe::FRAME_BYTES]; FRAMES_PER_SUPERFRAME],
        lc: &LinkControl,
        cc: u8,
    ) -> Result<Self, Error> {
        Self::new(frames, lc, cc, Kind::MsVoice)
    }

    /// The six bursts of a base station outbound voice superframe (voice sync Kind::BsVoice).
    pub fn outbound(
        frames: &[[u8; crate::ambe::FRAME_BYTES]; FRAMES_PER_SUPERFRAME],
        lc: &LinkControl,
        cc: u8,
    ) -> Result<Self, Error> {
        Self::new(frames, lc, cc, Kind::BsVoice)
    }

    /// The six bursts, A first.
    pub fn bursts(&self) -> &[Burst; BURSTS_PER_SUPERFRAME] {
        &self.bursts
    }

    /// The six outbound slots: each burst preceded by `cach`.
    pub fn slots(&self, cach: Cach) -> [OutboundSlot; BURSTS_PER_SUPERFRAME] {
        core::array::from_fn(|i| OutboundSlot::new(cach, self.bursts[i].clone()))
    }

    /// The six bursts as outbound slots with `cach` (the 288-bit outbound slot form).
    pub fn outbound_slots(&self, cach: Cach) -> [OutboundSlot; BURSTS_PER_SUPERFRAME] {
        self.slots(cach)
    }

    /// The bits of burst `i` (0 for A), 264 bits, a convenience for a stream builder.
    pub fn burst_bits(&self, i: usize) -> Bits<'_> {
        self.bursts
            .get(i)
            .map(|b| b.bits())
            .unwrap_or(Bits::empty())
    }
}

/// A constant assertion that the burst length is the one the voice layout expects.
const _: () = assert!(BURST_BITS == 264 && EMBEDDED_BITS == 32);
