//! The Common Announcement Channel: the 24 bits an outbound base station sends between bursts.
//!
//! Seven of them are the TACT field — access type, TDMA channel and LC start/stop, protected by Hamming (7,4) — and
//! the other seventeen carry a fragment of a Short LC. They are not sent as two neat fields: the TACT bits are spread
//! over the whole CACH for resistance to a fade, with payload bits filling the gaps, so this module interleaves them:
//!
//! ```text
//! TX(23) AT  P16 P15 P14  TC  P13 P12 P11  LS1  P10  P9  P8  LS0  P7  H2  P6  P5  P4  H1  P3  P2  P1  H0  P0
//! ```
//!
//! The colour code is *not* in the CACH: it rides in each burst's Slot Type (data) or EMB (voice). The access type
//! answers "is the inbound slot this CACH points at busy?", the TDMA channel says which slot follows.
//!
//! ETSI TS 102 361-1 §6.3 (figure 6.6), §9.1.4 (table 9.5) and §B.4.1 (figure B.9),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::bits::{BitBuf, Bits};
use crate::hamming::H74;
use crate::Error;

/// Bits in the CACH.
pub const BITS: usize = 24;

/// Bytes the CACH fills.
pub const BYTES: usize = 3;

/// Payload bits: 24 minus the 7 of the TACT field.
pub const PAYLOAD_BITS: usize = 17;

/// Whether the inbound slot is in use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccessType {
    /// Nothing is being sent there.
    Idle,
    /// A transmission is up, or the base station expects one.
    Busy,
}

/// Which TDMA channel the following outbound burst, and the inbound burst one slot later, use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TdmaChannel {
    /// Channel 1.
    One,
    /// Channel 2.
    Two,
}

/// Where a link control or CSBK fragment stands: the two bits of LCSS.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lcss {
    /// A single-fragment LC, or the first fragment of CSBK signalling.
    Single,
    /// First fragment of an LC.
    First,
    /// Last fragment of an LC or CSBK.
    Last,
    /// A continuation fragment.
    Continuation,
}

impl Lcss {
    /// The two bits, as the standard numbers them (00, 01, 10, 11).
    /// ETSI TS 102 361-1 §9.3.3 (table 9.20), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
    pub const fn bits(self) -> u8 {
        match self {
            Lcss::Single => 0b00,
            Lcss::First => 0b01,
            Lcss::Last => 0b10,
            Lcss::Continuation => 0b11,
        }
    }

    /// From the two bits; every value is defined.
    pub const fn from_bits(b: u8) -> Lcss {
        match b & 3 {
            0b00 => Lcss::Single,
            0b01 => Lcss::First,
            0b10 => Lcss::Last,
            _ => Lcss::Continuation,
        }
    }
}

/// The CACH of one outbound burst.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cach {
    /// Access type: the inbound slot's state.
    pub access: AccessType,
    /// Which TDMA channel is next.
    pub channel: TdmaChannel,
    /// Where the Short LC fragment stands.
    pub lcss: Lcss,
    /// The seventeen payload bits, most significant bit 16. A receiver collects four consecutive CACH bursts and
    /// hands their payloads to the Short LC decoder (a BPTC over 17-bit rows); this crate does not decode them.
    pub payload: u32,
}

impl Cach {
    /// A CACH with nothing to announce.
    pub const fn idle() -> Self {
        Cach {
            access: AccessType::Idle,
            channel: TdmaChannel::One,
            lcss: Lcss::Single,
            payload: 0,
        }
    }

    /// The four TACT data bits: access type, TDMA channel, LCSS(1), LCSS(0).
    /// ETSI TS 102 361-1 §9.1.4 (table 9.5), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
    pub const fn tact(&self) -> u8 {
        (matches!(self.access, AccessType::Busy) as u8) << 3
            | (matches!(self.channel, TdmaChannel::Two) as u8) << 2
            | self.lcss.bits()
    }

    /// From the four TACT data bits.
    pub const fn from_tact(t: u8) -> Self {
        Cach {
            access: if t & 0b1000 != 0 {
                AccessType::Busy
            } else {
                AccessType::Idle
            },
            channel: if t & 0b0100 != 0 {
                TdmaChannel::Two
            } else {
                TdmaChannel::One
            },
            lcss: Lcss::from_bits(t),
            payload: 0,
        }
    }

    /// The 24 bits in transmit order.
    pub fn to_bits(&self) -> BitBuf<BYTES> {
        let tact = H74.encode(self.tact() as u32) as u8;
        let payload = self.payload & ((1 << PAYLOAD_BITS) - 1);
        let mut out = BitBuf::new();
        for &f in ORDER.iter() {
            out.push(match f.0 & 0xE0 {
                0x20 => matches!(self.access, AccessType::Busy),
                0x40 => matches!(self.channel, TdmaChannel::Two),
                0x60 => self.lcss.bits() & (1 << f.bit()) != 0,
                0x80 => tact & (1 << f.bit()) != 0,
                _ => payload & (1 << f.bit()) != 0,
            });
        }
        out
    }

    /// The bytes of [`Cach::to_bits`].
    pub fn to_bytes(&self) -> [u8; BYTES] {
        let b = self.to_bits();
        let mut out = [0u8; BYTES];
        out.copy_from_slice(&b.raw()[..BYTES]);
        out
    }

    /// Read a CACH, correcting one bit of its TACT field: the CACH and how many bits were flipped.
    pub fn parse(bits: Bits<'_>) -> Result<(Cach, u8), Error> {
        if bits.len() != BITS {
            return Err(Error::Length);
        }
        // The seven TACT bits, as they sit in the Hamming (7,4) code word: AT is its bit 6, H(0) its bit 0.
        let mut tact = 0u8;
        let mut payload = 0u32;
        for (i, &f) in ORDER.iter().enumerate() {
            let v = bits.get(i);
            match f.0 & 0xE0 {
                0x20 => tact |= (v as u8) << 6,
                0x40 => tact |= (v as u8) << 5,
                0x60 => tact |= (v as u8) << (3 + f.bit()),
                0x80 => tact |= (v as u8) << f.bit(),
                _ => {
                    if v {
                        payload |= 1 << f.bit();
                    }
                }
            }
        }
        let mut word = tact as u32;
        let fixed = u8::from(H74.fix(&mut word));
        if H74.syndrome(word) != 0 {
            return Err(Error::Fec);
        }
        let mut out = Cach::from_tact(H74.data(word) as u8);
        out.payload = payload;
        Ok((out, fixed))
    }
}

/// What one transmitted CACH bit carries, packed in one byte: the top three bits are the kind (0x20 at, 0x40 tc,
/// 0x60 LCSS, 0x80 TACT parity, 0xA0 payload) and the low five the bit number. All the kind codes are 0x20 or
/// above, so the table's bytes cannot be mistaken for flash addresses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Field(u8);

impl Field {
    const AT: Field = Field(0x20);
    const TC: Field = Field(0x40);
    const fn lcss(n: u8) -> Field {
        Field(0x60 | n)
    }
    const fn h(n: u8) -> Field {
        Field(0x80 | n)
    }
    const fn p(n: u8) -> Field {
        Field(0xA0 | n)
    }
    const fn bit(self) -> u8 {
        self.0 & 0x1F
    }
}

/// The CACH interleaver: for each of the 24 transmitted bits, which field bit it carries.
/// ETSI TS 102 361-1 §B.4.1 (figure B.9), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
#[used]
static ORDER: [Field; BITS] = [
    Field::AT,
    Field::p(16),
    Field::p(15),
    Field::p(14),
    Field::TC,
    Field::p(13),
    Field::p(12),
    Field::p(11),
    Field::lcss(1),
    Field::p(10),
    Field::p(9),
    Field::p(8),
    Field::lcss(0),
    Field::p(7),
    Field::h(2),
    Field::p(6),
    Field::p(5),
    Field::p(4),
    Field::h(1),
    Field::p(3),
    Field::p(2),
    Field::p(1),
    Field::h(0),
    Field::p(0),
];
