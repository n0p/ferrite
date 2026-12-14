//! The Slot Type: twenty bits at the centre of every data burst that say what the other 196 bits are.
//!
//! Four bits of colour code, four of data type, twelve of Golay (20,8) parity. It is split around the burst's sync or
//! embedded signalling field — the first ten bits (colour code, data type, first two parity bits) before it, the last
//! ten after — which [`crate::burst`] takes care of. This module is the field itself.
//!
//! ETSI TS 102 361-1 §9.1.3 (table 9.4), §9.3.6 (table 9.22) and §B.3.1 (table B.11),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::blocks::GOLAY_20_8;
use crate::Error;

/// Bits in the Slot Type.
pub const BITS: usize = 20;

/// Bits of colour code.
pub const CC_BITS: usize = 4;

/// What the 196 payload bits of a data burst hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DataType {
    /// Privacy indicator information in a standalone burst (not defined by the standard yet).
    PiHeader,
    /// The start of a voice transmission, with its link control.
    VoiceLcHeader,
    /// The end of a transmission, with its link control.
    TerminatorWithLc,
    /// A control signalling block.
    Csbk,
    /// First block of a multi-block control message.
    MbcHeader,
    /// A following block of a multi-block control message.
    MbcContinuation,
    /// A packet data header.
    DataHeader,
    /// Rate ½ coded packet data.
    RateHalfData,
    /// Rate ¾ coded packet data (trellis coded).
    RateThreeQuarterData,
    /// Filler when there is nothing to send.
    Idle,
    /// Rate 1 coded packet data.
    RateOneData,
    /// A value the standard reserves.
    Reserved(u8),
}

impl DataType {
    /// The four bits, as table 9.22 numbers them.
    /// ETSI TS 102 361-1 §9.3.6 (table 9.22), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
    pub const fn bits(self) -> u8 {
        match self {
            DataType::PiHeader => 0b0000,
            DataType::VoiceLcHeader => 0b0001,
            DataType::TerminatorWithLc => 0b0010,
            DataType::Csbk => 0b0011,
            DataType::MbcHeader => 0b0100,
            DataType::MbcContinuation => 0b0101,
            DataType::DataHeader => 0b0110,
            DataType::RateHalfData => 0b0111,
            DataType::RateThreeQuarterData => 0b1000,
            DataType::Idle => 0b1001,
            DataType::RateOneData => 0b1010,
            DataType::Reserved(v) => v & 0b1111,
        }
    }

    /// From the four bits.
    pub const fn from_bits(b: u8) -> DataType {
        match b & 0b1111 {
            0b0000 => DataType::PiHeader,
            0b0001 => DataType::VoiceLcHeader,
            0b0010 => DataType::TerminatorWithLc,
            0b0011 => DataType::Csbk,
            0b0100 => DataType::MbcHeader,
            0b0101 => DataType::MbcContinuation,
            0b0110 => DataType::DataHeader,
            0b0111 => DataType::RateHalfData,
            0b1000 => DataType::RateThreeQuarterData,
            0b1001 => DataType::Idle,
            0b1010 => DataType::RateOneData,
            v => DataType::Reserved(v),
        }
    }
}

/// A data burst's Slot Type: which site's colour code it belongs to and what the payload is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlotType {
    /// Colour code, 0 to 15: the same code must appear in every burst of a transmission, so a receiver can tell two
    /// sites using the same channel apart.
    pub cc: u8,
    /// What the payload holds.
    pub data_type: DataType,
}

impl SlotType {
    /// A Slot Type.
    pub const fn new(cc: u8, data_type: DataType) -> Self {
        SlotType {
            cc: cc & 0x0F,
            data_type,
        }
    }

    /// The twenty bits, most significant (the first colour-code bit) in bit 19.
    pub fn to_u32(&self) -> u32 {
        let data = ((self.cc & 0x0F) << 4) | self.data_type.bits();
        GOLAY_20_8.encode(data as u32)
    }

    /// The three bytes holding the twenty bits, in transmission order (the last four bits unused).
    pub fn to_bytes(&self) -> [u8; 3] {
        let w = self.to_u32() << 4;
        [(w >> 16) as u8, (w >> 8) as u8, w as u8]
    }

    /// Read a Slot Type, correcting up to three bit errors: the field and how many bits were flipped.
    pub fn parse(w: u32) -> Result<(SlotType, u8), Error> {
        if w >> BITS != 0 {
            return Err(Error::Length);
        }
        // Golay (20,8): the matrix the standard prints has minimum distance 8, so three errors are always repaired.
        let (code, fixed) = GOLAY_20_8.decode(w, 3).ok_or(Error::Fec)?;
        let data = GOLAY_20_8.data_of(code) as u8;
        Ok((
            SlotType::new(data >> 4, DataType::from_bits(data & 0x0F)),
            fixed,
        ))
    }

    /// Read a Slot Type from its three bytes.
    pub fn from_bytes(b: &[u8; 3]) -> Result<(SlotType, u8), Error> {
        let w = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        SlotType::parse(w >> 4)
    }
}
