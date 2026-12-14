//! # um17
//!
//! M17 (the open VHF/UHF digital voice and data protocol) as everything below the modem sees it: callsigns, the
//! error-correcting codes, and the link set-up, stream and packet frames. Framing only; the 4FSK modem is u4fsk.
//! Part of udigimodes: `no_std`, no allocation, integer only.
//!
//! Every constant in this crate comes from the M17 specification (M17-Project/M17_spec, GPL-2.0): the section or
//! figure that states it is named in the comment above it. No text or table of the specification is reproduced
//! here; the prose is this crate's own, and so is the code.
//!
//! - [`address`]: up to nine characters of the 40-symbol alphabet, packed into the 48-bit DST and SRC fields.
//! - [`crc`]: the 16-bit CRC (polynomial 0x5935, initial value 0xFFFF) that checks an LSF and packet data.
//! - [`golay`]: Golay(24,12), up to three bit errors per codeword, which carries the LICH of every stream frame.
//! - [`conv`]: the rate 1/2, K=5 convolutional code, its three puncturing schemes and a soft-decision Viterbi
//!   decoder.
//! - [`interleave`]: the 368-bit quadratic permutation polynomial interleaver that sits between coder and frame.
//! - [`randomizer`]: the fixed 368-bit sequence every payload bit is XORed with last, in the physical layer.
//! - [`sync`]: the four 16-bit sync bursts that start a frame.
//! - [`lsf`]: the link set-up frame: DST, SRC, TYPE, 14 bytes of META and a CRC.
//! - [`stream`]: stream frames: the LICH, the frame number (whose top bit is the end of the stream) and 128 bits.
//! - [`packet`]: packet frames: 25-byte chunks with an EOF bit and a counter, splitting a packet and reassembly.
//! - [`sms`]: a short message as a packet (protocol 0x05) or as text in the META field.
//!
//! A frame is a 16-bit sync burst and a 368-bit payload: 384 bits, 40 ms at 9600 bit/s. [`FRAME_BYTES`] is what a
//! frame takes in a buffer. Bits are packed eight to a byte, most significant bit first, which is the order M17
//! sends them in. Soft bits ([`Soft`]) are `i8`: positive for a one, negative for a zero, zero for an erasure (a
//! punctured position), and the magnitude is the confidence.
//!
//! The payload a modem hands over is the randomized one: the physical layer XORs every one of its 368 bits with
//! [`randomizer::SEQUENCE`] after interleaving, so the frame types randomize in `encode` and derandomize in
//! `decode`, and a caller that builds or decodes a payload through them never sees the raw Type 4 bits.
//!
//! Not here: the 4FSK symbols, which belong to the modem ([`sync`] has only the sync words); BERT frames, whose
//! sync word is here but whose contents are a test pattern; and the GNSS and extended-callsign layouts of the META
//! field, of which [`lsf::Meta`] has only the tags. Encryption is not implemented either: the TYPE field names it,
//! the payload is left as it arrives.

#![no_std]
#![allow(clippy::needless_range_loop)] // indexed loops read better over bit positions

pub mod address;
pub mod bits;
pub mod conv;
pub mod crc;
pub mod golay;
pub mod interleave;
pub mod lsf;
pub mod packet;
pub mod randomizer;
pub mod sms;
pub mod stream;
pub mod sync;
pub mod utf8;

pub use address::{Address, Kind};
pub use conv::{Scheme, Viterbi};
pub use lsf::{Lsf, Meta, Type};
pub use packet::PacketFrame;
pub use randomizer::Randomizer;
pub use sms::Sms;
pub use stream::{Lich, StreamFrame};
pub use sync::Sync;

/// Bits in a frame's payload, after the sync burst.
pub const PAYLOAD_BITS: usize = 368;
/// Bytes a payload takes when packed (46).
pub const PAYLOAD_BYTES: usize = PAYLOAD_BITS / 8;
/// Bits in a sync burst.
pub const SYNC_BITS: usize = 16;
/// Bits in a whole frame: sync burst and payload.
pub const FRAME_BITS: usize = SYNC_BITS + PAYLOAD_BITS;
/// Bytes a whole frame takes when packed (48).
pub const FRAME_BYTES: usize = FRAME_BITS / 8;

/// A soft bit: positive is a one, negative a zero, zero is an erasure; the magnitude is the confidence.
pub type Soft = i8;

/// The soft form of a hard bit, at full confidence.
#[inline]
pub const fn sure(bit: u8) -> Soft {
    if bit & 1 != 0 {
        Soft::MAX
    } else {
        Soft::MIN
    }
}

/// The hard decision for a soft bit. An erasure reads as a zero, which only matters where a punctured position
/// could reach the Golay decoder, and it does not: only the convolutional part is punctured.
#[inline]
pub const fn hard(bit: Soft) -> u8 {
    (bit > 0) as u8
}
