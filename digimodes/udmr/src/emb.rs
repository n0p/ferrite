//! The EMB field: sixteen bits that ride in a voice burst's centre beside the embedded signalling.
//!
//! Four bits of colour code, one privacy bit (reserved, sent as zero), two of LC start/stop, and nine of quadratic
//! residue (16,7,6) parity. In a burst it arrives as two halves: the first eight bits before the 32-bit embedded
//! signalling field, the last eight after it ([`crate::burst`] places them).
//!
//! ETSI TS 102 361-1 §9.1.2 (table 9.3), §9.3.1 to §9.3.4 and §B.3.2 (table B.12),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::blocks::QR_16_7;
use crate::cach::Lcss;
use crate::Error;

/// Bits in the EMB field.
pub const BITS: usize = 16;

/// Bits of colour code.
pub const CC_BITS: usize = 4;

/// Bits of parity.
pub const PARITY_BITS: usize = 9;

/// The EMB of a voice burst.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Emb {
    /// Colour code, 0 to 15.
    pub cc: u8,
    /// Where the embedded link control stands.
    pub lcss: Lcss,
}

impl Emb {
    /// An EMB.
    pub const fn new(cc: u8, lcss: Lcss) -> Self {
        Emb {
            cc: cc & 0x0F,
            lcss,
        }
    }

    /// The seven data bits: colour code, the privacy bit (zero) and LCSS.
    /// ETSI TS 102 361-1 §9.3.2 (table 9.19): the privacy indicator is not defined and is sent as 0.
    pub const fn data(&self) -> u8 {
        (self.cc & 0x0F) << 3 | self.lcss.bits()
    }

    /// The sixteen bits, most significant (the first colour-code bit) in bit 15.
    pub fn to_u16(&self) -> u16 {
        QR_16_7.encode(self.data() as u32) as u16
    }

    /// The two halves as a burst carries them: the first eight bits, then the last eight.
    pub fn to_bytes(&self) -> [u8; 2] {
        let w = self.to_u16();
        [(w >> 8) as u8, w as u8]
    }

    /// Read an EMB, correcting up to two bit errors: the field and how many bits were flipped.
    pub fn parse(w: u16) -> Result<(Emb, u8), Error> {
        let (code, fixed) = QR_16_7.decode(w as u32, 2).ok_or(Error::Fec)?;
        let data = QR_16_7.data_of(code) as u8;
        // Bit 2 of the data is the privacy indicator: reserved, and the standard sends it as 0. Accept either value on
        // receive (a transmitter that sets it is still readable) but never set it on transmit.
        Ok((Emb::new(data >> 3, Lcss::from_bits(data & 0b11)), fixed))
    }

    /// Read an EMB from its two halves.
    pub fn from_bytes(b: &[u8; 2]) -> Result<(Emb, u8), Error> {
        Emb::parse((b[0] as u16) << 8 | b[1] as u16)
    }
}
