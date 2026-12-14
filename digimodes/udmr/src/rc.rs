//! The Reverse Channel PDU: eleven bits a mobile sends back to a base station, protected for a single burst.
//!
//! Per the variable-length BPTC of §B.2.2 this is one row: eleven information bits with Hamming (16,11,4) parity,
//! then a parity-check row that is a copy of that row — 32 bits in all, which is what a data burst's centre has room
//! for beside the 16-bit EMB. In a burst the bits are interleaved with the EMB's (annex E, table E.2); [`crate::burst`]
//! does that.
//!
//! ETSI TS 102 361-1 §9.1.5 (table 9.6) and §B.2.2 (figure B.4),
//! `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.

use crate::bits::Bits;
use crate::hamming::H1611;
use crate::Error;

/// Information bits in the PDU.
pub const INFO_BITS: usize = 11;

/// Bits on the air: the 16-bit code word and its 16-bit copy.
pub const BITS: usize = 32;

/// A Reverse Channel PDU: the eleven information bits, most significant first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rc {
    /// The information, right-aligned in eleven bits.
    pub info: u16,
}

impl Rc {
    /// A PDU from its eleven bits.
    pub const fn new(info: u16) -> Self {
        Rc {
            info: info & ((1 << INFO_BITS) - 1),
        }
    }

    /// The 16-bit code word: information and Hamming (16,11,4) parity.
    pub fn codeword(&self) -> u16 {
        H1611.encode(self.info as u32) as u16
    }

    /// The 32 bits, code word first then its copy, in transmission order.
    pub fn to_bits(&self) -> [u8; 4] {
        let w = self.codeword();
        let full = (w as u32) << 16 | w as u32;
        [
            (full >> 24) as u8,
            (full >> 16) as u8,
            (full >> 8) as u8,
            full as u8,
        ]
    }

    /// Read the 32 bits, repairing one bit of the code word and one of the copy: the PDU and how many bits were
    /// flipped.
    pub fn parse(bits: Bits<'_>) -> Result<(Rc, u8), Error> {
        if bits.len() != BITS {
            return Err(Error::Length);
        }
        let mut cw = bits.get_bits(0, 16).ok_or(Error::Length)? as u32;
        let copy = bits.get_bits(16, 16).ok_or(Error::Length)? as u32;
        let mut fixed = u8::from(H1611.fix(&mut cw));
        // The copy is unprotected: one wrong bit is repaired against the (now valid) code word, more is a failure.
        let diff = cw ^ copy;
        if diff != 0 {
            if diff.count_ones() != 1 {
                return Err(Error::Fec);
            }
            fixed = fixed.saturating_add(1);
        }
        Ok((Rc::new(H1611.data(cw) as u16), fixed))
    }
}
