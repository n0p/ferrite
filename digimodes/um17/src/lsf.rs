//! The link set-up frame: the first frame of a transmission, and the only one that says what the rest of it is
//! (M17 spec, Link Setup and LSF).
//!
//! The link set-up data is DST and SRC (48 bits each, see [`crate::address`]), a 16-bit TYPE field and 14 bytes of
//! META. The frame adds a 16-bit CRC over those 28 bytes, so 30 bytes and 240 bits, which are convolutionally
//! coded, punctured with P1 and interleaved into the 368-bit payload, and then randomized like every other frame's
//! (M17 spec Part I §2.7).

use crate::bits::{Reader, Writer};
use crate::{conv, crc, interleave, randomizer, Address, Soft, PAYLOAD_BITS, PAYLOAD_BYTES};

/// Bytes of link set-up data: DST, SRC, TYPE and META.
pub const DATA_BYTES: usize = 28;
/// Bytes of META.
pub const META_BYTES: usize = 14;
/// Bytes in the frame: the data and its CRC.
pub const BYTES: usize = 30;
/// Bits in the frame, which is what the coder takes.
pub const BITS: usize = BYTES * 8;

/// DATA TYPE field values, stream mode only (M17 spec, LSF TYPE).
pub const DATA_TYPE_RESERVED: u8 = 0;
/// The payload is data.
pub const DATA_TYPE_DATA: u8 = 1;
/// The payload is voice.
pub const DATA_TYPE_VOICE: u8 = 2;
/// The first 64 bits of each frame are voice, the rest data.
pub const DATA_TYPE_VOICE_DATA: u8 = 3;

/// ENCRYPTION TYPE field values.
pub const ENC_NONE: u8 = 0;
/// Encryption type: scrambler.
pub const ENC_SCRAMBLER: u8 = 1;
/// Encryption type: AES.
pub const ENC_AES: u8 = 2;

/// What the 14 bytes of META hold, when encryption is none: the TYPE field's subtype bits (M17 spec, LSF META).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Meta {
    /// Text, four blocks of 13 bytes with a control byte: see [`crate::sms`].
    Text,
    /// GNSS position, a 112-bit layout of its own.
    Gnss,
    /// Extended callsign data: the originator, and for reflector traffic the reflector's name.
    Callsigns,
    /// Reserved; a receiver ignores the field.
    Reserved,
}

impl Meta {
    /// The META field type for a subtype value.
    pub const fn of(subtype: u8) -> Meta {
        match subtype & 3 {
            0 => Meta::Text,
            1 => Meta::Gnss,
            2 => Meta::Callsigns,
            _ => Meta::Reserved,
        }
    }

    /// The subtype value.
    pub const fn value(self) -> u8 {
        match self {
            Meta::Text => 0,
            Meta::Gnss => 1,
            Meta::Callsigns => 2,
            Meta::Reserved => 3,
        }
    }
}

/// The 16-bit TYPE field, which is laid out the same way in both modes (M17 spec, LSF TYPE).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Type {
    /// Bit 0: stream mode when set, packet mode when clear.
    pub packet_stream: bool,
    /// Bits 2..1: DATA TYPE (stream mode; reserved in packet mode).
    pub data_type: u8,
    /// Bits 4..3: ENCRYPTION TYPE.
    pub encryption: u8,
    /// Bits 6..5: ENCRYPTION SUBTYPE, the META type when encryption is none.
    pub subtype: u8,
    /// Bits 10..7: CHANNEL ACCESS NUMBER, four bits that may filter who is heard.
    pub can: u8,
    /// Bit 11: the stream is signed (stream mode only).
    pub signed: bool,
}

impl Type {
    /// A packet mode TYPE field with the given META type.
    pub const fn packet(meta: Meta) -> Type {
        Type { packet_stream: false, data_type: 0, encryption: ENC_NONE, subtype: meta.value(), can: 0, signed: false }
    }

    /// A stream mode TYPE field with the given data type and META type.
    pub const fn stream(data_type: u8, meta: Meta) -> Type {
        Type { packet_stream: true, data_type, encryption: ENC_NONE, subtype: meta.value(), can: 0, signed: false }
    }

    /// The field as it goes on the air.
    pub const fn to_u16(self) -> u16 {
        (self.packet_stream as u16)
            | (((self.data_type & 3) as u16) << 1)
            | (((self.encryption & 3) as u16) << 3)
            | (((self.subtype & 3) as u16) << 5)
            | (((self.can & 0xF) as u16) << 7)
            | ((self.signed as u16) << 11)
    }

    /// The field from what arrived; reserved bits 15..12 are ignored.
    pub const fn from_u16(w: u16) -> Type {
        Type {
            packet_stream: w & 1 != 0,
            data_type: ((w >> 1) & 3) as u8,
            encryption: ((w >> 3) & 3) as u8,
            subtype: ((w >> 5) & 3) as u8,
            can: ((w >> 7) & 0xF) as u8,
            signed: w & (1 << 11) != 0,
        }
    }

    /// Stream mode (else packet mode).
    pub const fn is_stream(self) -> bool {
        self.packet_stream
    }

    /// The META type this field names, when encryption is none.
    pub const fn meta(self) -> Meta {
        Meta::of(self.subtype)
    }
}

/// A link set-up frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Lsf {
    /// Destination address.
    pub dst: Address,
    /// Source address: the station transmitting, never the originator for a repeated stream.
    pub src: Address,
    /// The TYPE field.
    pub kind: Type,
    /// META: text, GNSS position, extended callsigns, or cryptographic data when encryption is on.
    pub meta: [u8; META_BYTES],
}

impl Lsf {
    pub const fn new() -> Self {
        Lsf { dst: [0; 6], src: [0; 6], kind: Type::packet(Meta::Text), meta: [0; META_BYTES] }
    }

    /// The frame contents, CRC included, big endian: 30 bytes.
    pub fn to_bytes(&self) -> [u8; BYTES] {
        let mut b = [0u8; BYTES];
        {
            let mut w = Writer::new(&mut b, 0);
            w.put_bytes(&self.dst);
            w.put_bytes(&self.src);
            w.put(self.kind.to_u16() as u32, 16);
            w.put_bytes(&self.meta);
        }
        let c = crc::crc(&b[..DATA_BYTES]);
        crate::bits::set_u32(&mut b, DATA_BYTES * 8, 16, c as u32);
        b
    }

    /// The frame from its 30 bytes, if the CRC checks.
    pub fn from_bytes(b: &[u8; BYTES]) -> Option<Self> {
        if crc::update(crc::INIT, b) != crc::GOOD {
            return None;
        }
        let mut r = Reader::new(b, 0);
        let mut lsf = Lsf::new();
        r.get_bytes(&mut lsf.dst);
        r.get_bytes(&mut lsf.src);
        lsf.kind = Type::from_u16(r.get(16) as u16);
        r.get_bytes(&mut lsf.meta);
        Some(lsf)
    }

    /// The CRC this frame's data gets.
    pub fn crc(&self) -> u16 {
        crc::crc(&self.to_bytes()[..DATA_BYTES])
    }

    /// Code the frame into a payload: 240 bits with four flush bits, convolutionally coded, punctured with P1,
    /// interleaved, and randomized as the physical layer sends it. Stack: 61 bytes of coded bits and 46 of
    /// punctured ones.
    pub fn encode(&self, out: &mut [u8; PAYLOAD_BYTES]) {
        let bytes = self.to_bytes();
        let mut coded = [0u8; conv::Scheme::P1.coded().div_ceil(8)];
        conv::encode(&bytes, BITS, &mut coded);
        let mut punctured = [0u8; PAYLOAD_BYTES];
        conv::puncture(conv::Scheme::P1, &coded, conv::Scheme::P1.coded(), &mut punctured);
        interleave::interleave(&punctured, out);
        randomizer::randomize(out);
    }

    /// Decode a payload from the soft bits the demodulator gives, undoing the randomizer, interleaving, puncturing
    /// and the convolutional code. `None` if the Viterbi decoder overflows or the CRC does not check.
    ///
    /// Stack: 736 soft bits (the received ones and their derandomized copy), 488 depunctured ones and 30 bytes.
    /// Kept out of line (`#[inline(never)]`): inlined into `M17Layer::read`, their buffers sat in the DSP task's
    /// frame on every block of audio (SAFE-8.3).
    #[inline(never)]
    pub fn decode(soft: &[Soft; PAYLOAD_BITS]) -> Option<Self> {
        let mut received = *soft;
        randomizer::derandomize_soft(&mut received);
        let mut gathered = [0; PAYLOAD_BITS];
        interleave::deinterleave(&received, &mut gathered);
        let mut soft_coded = [0; conv::Scheme::P1.coded()];
        conv::depuncture(conv::Scheme::P1, &gathered, conv::Scheme::P1.coded(), &mut soft_coded);
        let mut bits = [0u8; BYTES];
        if conv::viterbi(&soft_coded, &mut bits)? != BITS {
            return None;
        }
        Lsf::from_bytes(&bits)
    }
}
