//! Bursts: 264 bits with their fields where the standard puts them, and the outbound slot that adds the CACH.
//!
//! A burst is two 108-bit payload halves around a 48-bit centre (ETSI TS 102 361-1 §4.2.2, figure 4.3). What the
//! halves hold and what the centre holds depends on the burst:
//!
//! ```text
//! voice, sync          VS(215)…VS(108)   48-bit voice sync      VS(107)…VS(0)
//! voice, embedded      VS(215)…VS(108)  EMB 8 | 32 bits | EMB 8  VS(107)…VS(0)
//! data, sync           I(195)…I(98)   slot type 10 | sync | 10   I(97)…I(0)
//! data, embedded       I(195)…I(98)   slot type 10 | EMB+RC | 10  I(97)…I(0)
//! ```
//!
//! A data burst's centre can be the data sync or reverse channel signalling: the same 16-bit EMB, scattered through
//! the 48 bits together with an eleven-bit RC PDU and its protection (annex E, table E.2, done by [`Burst::data_with_rc`]).
//!
//! The data burst's 196 payload bits are the BPTC(196,96) code word in transmit order, and its 20-bit Slot Type is
//! split around the centre: colour code, data type and the first two Golay bits before it, the last ten Golay bits
//! after (annex E, table E.1). A voice burst's vocoder bits run from VS(215) at the first bit to VS(0) at the last
//! (table E.5), and its EMB halves sit either side of the embedded signalling (table E.6).
//!
//! On the outbound channel a 24-bit CACH precedes each burst, so one slot is 288 bits ([`OutboundSlot`]) — figure 4.5.
//!
//! Bit orders: ETSI TS 102 361-1 annex E, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::bits::{BitBuf, Bits};
use crate::bptc;
use crate::cach::Cach;
use crate::emb::Emb;
use crate::hamming::H1611;
use crate::rc::Rc;
use crate::slot::SlotType;
use crate::sync::{self, Kind};
use crate::Error;
use crate::{
    BURST_BITS, BURST_BYTES, CACH_BITS, CENTRE_BITS, EMBEDDED_BITS, EMB_BITS, PAYLOAD_BITS,
    SLOT_BITS, SLOT_BYTES, SLOT_TYPE_HALF_BITS, VOCODER_BITS,
};

/// Bytes a burst fills: 33, 264 bits exact.
pub const BYTES: usize = BURST_BYTES;

/// Where the left payload half ends and the centre begins.
const CENTRE: usize = 108;

/// Where the right payload half begins.
const RIGHT: usize = CENTRE + CENTRE_BITS;

/// Where a data burst's right payload begins, past the second Slot Type half.
const RIGHT_PAYLOAD: usize = RIGHT + SLOT_TYPE_HALF_BITS;

/// Bytes a 196-bit payload needs.
const PAYLOAD_BYTES: usize = PAYLOAD_BITS / 8 + 1;

/// Bytes a 216-bit vocoder payload needs.
const VOCODER_BYTES: usize = VOCODER_BITS / 8;

/// One burst.
#[derive(Clone, PartialEq, Eq)]
pub struct Burst {
    b: BitBuf<BYTES>,
}

impl Burst {
    /// A burst from 264 bits already in transmission order.
    pub fn from_bits(bits: Bits<'_>) -> Result<Self, Error> {
        if bits.len() != BURST_BITS {
            return Err(Error::Length);
        }
        let mut b = BitBuf::new();
        if !b.push_slice(bits) {
            return Err(Error::Length);
        }
        Ok(Burst { b })
    }

    /// An empty burst, for building one field at a time.
    fn blank() -> Self {
        Burst { b: BitBuf::new() }
    }

    /// The bits, in transmission order.
    pub fn bits(&self) -> Bits<'_> {
        self.b.bits()
    }

    /// The bytes: 264 bits, 33 of them, every bit used.
    pub fn to_bytes(&self) -> [u8; BYTES] {
        *self.b.raw()
    }

    /// A voice burst whose centre is the frame sync: `vocoder` is VS(215) down to VS(0), 216 bits.
    pub fn voice_with_sync(vocoder: Bits<'_>, kind: Kind) -> Result<Self, Error> {
        if vocoder.len() != VOCODER_BITS {
            return Err(Error::Length);
        }
        let mut s = Burst::blank();
        s.b.push_slice(vocoder.slice(0, CENTRE).ok_or(Error::Length)?);
        s.b.push_bits(kind.pattern(), sync::BITS);
        s.b.push_slice(vocoder.slice(CENTRE, CENTRE).ok_or(Error::Length)?);
        Ok(s)
    }

    /// A voice burst whose centre is embedded signalling: the 16-bit EMB split 8 + 8 around `embedded`, 32 bits of
    /// link control or reverse channel.
    pub fn voice_with_emb(vocoder: Bits<'_>, emb: &Emb, embedded: Bits<'_>) -> Result<Self, Error> {
        if vocoder.len() != VOCODER_BITS || embedded.len() != EMBEDDED_BITS {
            return Err(Error::Length);
        }
        let e = emb.to_bytes();
        let mut s = Burst::blank();
        s.b.push_slice(vocoder.slice(0, CENTRE).ok_or(Error::Length)?);
        s.b.push_bits(e[0] as u64, 8);
        s.b.push_slice(embedded);
        s.b.push_bits(e[1] as u64, 8);
        s.b.push_slice(vocoder.slice(CENTRE, CENTRE).ok_or(Error::Length)?);
        Ok(s)
    }

    /// A data or control burst whose centre is the data sync: `payload` is 196 bits (a BPTC code word in transmit
    /// order), `slot` the Slot Type whose twenty bits are split around the centre.
    pub fn data_with_sync(payload: Bits<'_>, slot: &SlotType, kind: Kind) -> Result<Self, Error> {
        if payload.len() != PAYLOAD_BITS {
            return Err(Error::Length);
        }
        let st = slot.to_u32();
        let mut s = Burst::blank();
        s.b.push_slice(payload.slice(0, 98).ok_or(Error::Length)?);
        s.b.push_bits((st >> 10) as u64, SLOT_TYPE_HALF_BITS);
        s.b.push_bits(kind.pattern(), sync::BITS);
        s.b.push_bits((st & 0x3FF) as u64, SLOT_TYPE_HALF_BITS);
        s.b.push_slice(payload.slice(98, 98).ok_or(Error::Length)?);
        Ok(s)
    }

    /// A data burst from a 96-bit PDU, through BPTC(196,96): what a CSBK, a header or a short data block travels in.
    pub fn data_pdu(
        pdu: &[u8; bptc::INFO_BYTES],
        slot: &SlotType,
        kind: Kind,
    ) -> Result<Self, Error> {
        let code = bptc::encode(pdu);
        Burst::data_with_sync(code.bits(), slot, kind)
    }

    /// A data or control burst whose centre is embedded signalling: the EMB and an eleven-bit Reverse Channel PDU,
    /// scattered through the 48 bits as annex E table E.2 lays them out.
    pub fn data_with_rc(
        payload: Bits<'_>,
        slot: &SlotType,
        emb: &Emb,
        rc: &Rc,
    ) -> Result<Self, Error> {
        if payload.len() != PAYLOAD_BITS {
            return Err(Error::Length);
        }
        let st = slot.to_u32();
        let e = emb.to_u16();
        let cw = rc.codeword();
        let mut s = Burst::blank();
        s.b.push_slice(payload.slice(0, 98).ok_or(Error::Length)?);
        s.b.push_bits((st >> 10) as u64, SLOT_TYPE_HALF_BITS);
        for f in RC_CENTRE.iter() {
            // The parity-check row is a copy of the code word (§B.2.2), so both read the same bit.
            s.b.push(match *f {
                RcField::Emb(n) => (e >> (EMB_BITS - 1 - n as usize)) & 1 != 0,
                RcField::Cw(n) | RcField::Pc(n) => (cw >> (15 - n as usize)) & 1 != 0,
            });
        }
        s.b.push_bits((st & 0x3FF) as u64, SLOT_TYPE_HALF_BITS);
        s.b.push_slice(payload.slice(98, 98).ok_or(Error::Length)?);
        Ok(s)
    }

    /// The centre field, 48 bits.
    pub fn centre(&self) -> Bits<'_> {
        self.b
            .bits()
            .slice(CENTRE, CENTRE_BITS)
            .unwrap_or(Bits::empty())
    }

    /// The centre matched against the sync patterns, in either sense.
    pub fn sync(&self, max_errors: u8) -> Option<sync::Hit> {
        let w = self.centre().get_bits(0, sync::BITS)?;
        sync::best(w, max_errors)
    }

    /// Whether the centre is a voice sync, a data sync, or the frame sync of some other kind.
    pub fn shape(&self, max_errors: u8) -> Option<Kind> {
        self.sync(max_errors).map(|h| h.kind)
    }

    /// The left payload half, 108 bits (voice) — the first field of a voice burst.
    pub fn left(&self) -> Bits<'_> {
        self.b.bits().slice(0, CENTRE).unwrap_or(Bits::empty())
    }

    /// The right payload half, 108 bits — the last field of a voice burst.
    pub fn right(&self) -> Bits<'_> {
        self.b.bits().slice(RIGHT, CENTRE).unwrap_or(Bits::empty())
    }

    /// The vocoder bits of a voice burst, VS(215) first, 216 of them.
    pub fn vocoder(&self) -> BitBuf<VOCODER_BYTES> {
        let mut v = BitBuf::new();
        v.push_slice(self.left());
        v.push_slice(self.right());
        v
    }

    /// The 196 payload bits of a data burst, in transmit order: 98 from each side of the centre, round the Slot Type.
    pub fn payload(&self) -> BitBuf<PAYLOAD_BYTES> {
        let mut p = BitBuf::new();
        if let Some(l) = self.b.bits().slice(0, 98) {
            p.push_slice(l);
        }
        if let Some(r) = self.b.bits().slice(RIGHT_PAYLOAD, 98) {
            p.push_slice(r);
        }
        p
    }

    /// The 32 bits of embedded signalling in the centre of a voice burst (link control or reverse channel).
    pub fn embedded(&self) -> Bits<'_> {
        self.b
            .bits()
            .slice(CENTRE + 8, EMBEDDED_BITS)
            .unwrap_or(Bits::empty())
    }

    /// The Slot Type of a data burst, corrected: the field and how many bits were flipped.
    pub fn slot_type(&self) -> Result<(SlotType, u8), Error> {
        let mut w = 0u32;
        for i in 0..SLOT_TYPE_HALF_BITS {
            w = (w << 1) | self.b.get(CENTRE - SLOT_TYPE_HALF_BITS + i) as u32;
        }
        for i in 0..SLOT_TYPE_HALF_BITS {
            w = (w << 1) | self.b.get(RIGHT + i) as u32;
        }
        SlotType::parse(w)
    }

    /// The EMB of a voice burst with embedded signalling, corrected: the field and how many bits were flipped.
    pub fn emb(&self) -> Result<(Emb, u8), Error> {
        let first = self.b.bits().get_bits(CENTRE, 8).ok_or(Error::Length)? as u8;
        let last = self
            .b
            .bits()
            .get_bits(CENTRE + 8 + EMBEDDED_BITS, 8)
            .ok_or(Error::Length)? as u8;
        Emb::from_bytes(&[first, last])
    }

    /// The EMB and Reverse Channel PDU of a data burst with embedded signalling, both repaired: how many bits were
    /// flipped in total.
    pub fn rc_centre(&self) -> Result<(Emb, Rc, u8), Error> {
        let mut emb = 0u16;
        let mut cw = 0u16;
        let mut copy = 0u16;
        for (i, f) in RC_CENTRE.iter().enumerate() {
            let bit = self.b.get(CENTRE + i);
            match *f {
                RcField::Emb(n) => emb |= (bit as u16) << (EMB_BITS - 1 - n as usize),
                RcField::Cw(n) => cw |= (bit as u16) << (15 - n as usize),
                RcField::Pc(n) => copy |= (bit as u16) << (15 - n as usize),
            }
        }
        let (e, fixed_emb) = Emb::parse(emb)?;
        let mut word = cw as u32;
        let mut fixed = u8::from(H1611.fix(&mut word));
        let diff = word as u16 ^ copy;
        if diff != 0 {
            if diff.count_ones() != 1 {
                return Err(Error::Fec);
            }
            fixed = fixed.saturating_add(1);
        }
        Ok((
            e,
            Rc::new(H1611.data(word) as u16),
            fixed.saturating_add(fixed_emb),
        ))
    }

    /// The 196 bits of a data burst decoded through BPTC(196,96): the 96-bit PDU and how many bits were repaired.
    pub fn pdu(&self) -> Result<([u8; bptc::INFO_BYTES], u8), Error> {
        let p = self.payload();
        bptc::decode(p.bits())
    }
}

impl core::fmt::Debug for Burst {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Burst")
            .field("bits", &self.b.bits())
            .finish()
    }
}

/// What one bit of a data burst's embedded-signalling centre carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RcField {
    /// EMB code word bit `n`, the first (the colour code's top bit) numbered 0.
    Emb(u8),
    /// Reverse Channel code word bit `n`, information then Hamming parity.
    Cw(u8),
    /// Bit `n` of the parity-check row, a copy of the code word.
    Pc(u8),
}

/// The centre of a data burst carrying Reverse Channel signalling, in transmission order: the EMB's bits and the RC
/// PDU's interleaved with them.
/// ETSI TS 102 361-1 annex E (table E.2), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static RC_CENTRE: [RcField; 48] = [
    RcField::Emb(0),
    RcField::Emb(1),
    RcField::Emb(2),
    RcField::Emb(3),
    RcField::Emb(4),
    RcField::Emb(5),
    RcField::Emb(6),
    RcField::Emb(7),
    RcField::Cw(0),
    RcField::Pc(7),
    RcField::Cw(1),
    RcField::Pc(6),
    RcField::Cw(2),
    RcField::Pc(5),
    RcField::Cw(3),
    RcField::Pc(4),
    RcField::Cw(4),
    RcField::Pc(3),
    RcField::Cw(5),
    RcField::Pc(2),
    RcField::Cw(6),
    RcField::Pc(1),
    RcField::Cw(7),
    RcField::Pc(0),
    RcField::Cw(8),
    RcField::Pc(15),
    RcField::Cw(9),
    RcField::Pc(14),
    RcField::Cw(10),
    RcField::Pc(13),
    RcField::Cw(11),
    RcField::Pc(12),
    RcField::Cw(12),
    RcField::Pc(11),
    RcField::Cw(13),
    RcField::Pc(10),
    RcField::Cw(14),
    RcField::Pc(9),
    RcField::Cw(15),
    RcField::Pc(8),
    RcField::Emb(8),
    RcField::Emb(9),
    RcField::Emb(10),
    RcField::Emb(11),
    RcField::Emb(12),
    RcField::Emb(13),
    RcField::Emb(14),
    RcField::Emb(15),
];

/// One outbound slot: the CACH that precedes a burst and the burst itself, 288 bits.
///
/// The CACH exists on the outbound channel only: a mobile station's slot leaves its 2,5 ms as guard time for the
/// power amplifier ramp and propagation delay (ETSI TS 102 361-1 §4.2.2 and §6.3).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutboundSlot {
    /// The CACH that precedes the burst.
    pub cach: Cach,
    /// The burst.
    pub burst: Burst,
}

impl OutboundSlot {
    /// A slot from its two fields.
    pub const fn new(cach: Cach, burst: Burst) -> Self {
        OutboundSlot { cach, burst }
    }

    /// The 288 bits, CACH first.
    pub fn to_bits(&self) -> BitBuf<SLOT_BYTES> {
        let mut s = BitBuf::new();
        s.push_slice(self.cach.to_bits().bits());
        s.push_slice(self.burst.bits());
        s
    }

    /// The 36 bytes of [`OutboundSlot::to_bits`].
    pub fn to_bytes(&self) -> [u8; SLOT_BYTES] {
        *self.to_bits().raw()
    }

    /// Read a slot: the CACH and burst, with how many CACH bits had to be repaired.
    pub fn parse(bits: Bits<'_>) -> Result<(Self, u8), Error> {
        if bits.len() != SLOT_BITS {
            return Err(Error::Length);
        }
        let (cach, fixed) = Cach::parse(bits.slice(0, CACH_BITS).ok_or(Error::Length)?)?;
        let burst = Burst::from_bits(bits.slice(CACH_BITS, BURST_BITS).ok_or(Error::Length)?)?;
        Ok((OutboundSlot { cach, burst }, fixed))
    }

    /// Read a slot from its bytes.
    pub fn from_bytes(b: &[u8; SLOT_BYTES]) -> Result<(Self, u8), Error> {
        OutboundSlot::parse(Bits::full(b))
    }
}
