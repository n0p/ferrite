//! # udmr
//!
//! DMR Tier II layer 2 for microcontrollers: the bit and frame layer between the 4FSK modem (u4fsk) and whatever
//! reads or writes a call — a voice superframe's link control, a CSBK, a text message. Framing only: no modem, no
//! vocoder, no transmission timing.
//!
//! Everything works on *bits in transmission order*: a field's most significant bit first, packed high bit first into
//! bytes ([`bits::Bits`]). One burst is 264 bits (132 dibits, 27,5 ms of the 30 ms slot); on the outbound channel a
//! 24-bit CACH sits between bursts, so one outbound slot is 288 bits ([`burst::OutboundSlot`]).
//!
//! - [`sync`]: the 48-bit frame sync patterns (BS and MS, voice and data, the reverse channel, and the reserved one)
//!   with a detector that tolerates wrong bits and an inverted signal.
//! - [`cach`]: the 24-bit Common Announcement Channel: access type, TDMA channel, LC start/stop, 17 payload bits.
//! - [`slot`]: the 20-bit Slot Type of a data burst: colour code, data type, Golay (20,8) parity.
//! - [`emb`]: the 16-bit EMB field of a voice burst: colour code, privacy, LCSS, quadratic residue (16,7,6) parity.
//! - [`rc`]: the Reverse Channel PDU a data burst can carry beside its EMB.
//! - [`hamming`], [`blocks`]: the small codes those fields and [`bptc`] are built from.
//! - [`bptc`]: the BPTC(196,96) block product turbo code of every data and control payload.
//! - [`rs`]: the Reed-Solomon (12,9) code over GF(2^8) behind a link control's 24-bit checksum.
//! - [`crc`]: the CRC-CCITT and CRC-8 checks DMR uses.
//! - [`burst`]: voice and data bursts assembled and taken apart, with sync, EMB and CACH where they belong.
//! - [`ambe`]: the AMBE+2 channel frames in a voice burst's 216 vocoder bits, 72 bits each back to 49 vocoder bits.
//! - [`lc`]: voice Link Control — Group/Unit Voice Channel User and Terminator with LC (RS(12,9) with 0x96/0x99
//!   masks), the embedded LC BPTC(128,72) fragments of bursts B..E, and the six-burst voice superframe builder.
//! - [`csbk`]: control signalling blocks — unit-to-unit (P2P), broadcast, preamble, NACK — with CRC and colour code.
//! - [`shortdata`]: UDT short data (SMS): header, payload, CRC and a simple text codec.
//!
//! Sizes are fixed: every buffer is a plain array whose length is a constant of the standard, so nothing allocates
//! and every parser has a documented bound.
//!
//! # Sources
//!
//! The numbers here are facts of the air interface, taken from the published standard and cited table by table in the
//! comment above each constant. Nothing else was consulted for them.
//!
//! - ETSI TS 102 361-1, *DMR Air Interface (AI) protocol* — layer 2 and 3 framing, FEC, burst bit orders:
//!   `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`
//!   (read here as V1.4.5, `https://github.com/pd0mz/go-dmr/blob/master/docs/ts_10236101v010405p.pdf`; the tables
//!   below are the same in both).
//! - ETSI TS 102 361-2, *DMR voice and generic services and facilities* — CSBK opcodes and their PDUs:
//!   `https://www.etsi.org/deliver/etsi_ts/102300_102399/10236102/02.05.01_60/ts_10236102v020501p.pdf`

#![no_std]
#![forbid(unsafe_code)]

pub mod ambe;
pub mod bits;
pub mod blocks;
pub mod bptc;
pub mod burst;
pub mod cach;
pub mod crc;
pub mod csbk;
pub mod emb;
pub mod hamming;
pub mod lc;
pub mod rc;
pub mod rs;
pub mod shortdata;
pub mod slot;
pub mod sync;

pub use bits::{BitBuf, BitReader, Bits};
pub use blocks::{GOLAY_20_8, QR_16_7};
pub use burst::{Burst, OutboundSlot};
pub use cach::{AccessType, Cach, Lcss, TdmaChannel};
pub use csbk::{Csbk, Opcode, Pdu};
pub use emb::Emb;
pub use lc::{LinkControl, VoiceSuperframe};
pub use rc::Rc;
pub use rs::{DATA_SYMBOLS, PARITY_SYMBOLS};
pub use shortdata::{ShortData, UdtFormat};
pub use slot::{DataType, SlotType};
pub use sync::{Kind, SyncDetector};

/// Bits in one burst: 132 dibits of two bits, transmitted in 27,5 ms of the 30 ms slot.
/// ETSI TS 102 361-1 §4.2.2 (figure 4.3), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const BURST_BITS: usize = 264;

/// Dibits (4FSK symbols) in one burst: 264 bits / 2.
/// ETSI TS 102 361-1 annex E, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SYMBOLS_PER_BURST: usize = 132;

/// Bytes a burst needs: 264 bits, 33 exact.
pub const BURST_BYTES: usize = BURST_BITS / 8;

/// Microseconds one burst's 264 bits occupy, inside a 30 000 µs slot.
/// ETSI TS 102 361-1 §4.2.2, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const BURST_US: u32 = 27_500;

/// Microseconds of one TDMA slot (one burst plus 2,5 ms of CACH or guard time).
/// ETSI TS 102 361-1 §4.2.2 (figures 4.4 and 4.5), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SLOT_US: u32 = 30_000;

/// Microseconds of the two-slot TDMA frame.
/// ETSI TS 102 361-1 §4.2.1, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const FRAME_US: u32 = 60_000;

/// Microseconds of the six-burst voice superframe (bursts A to F).
/// ETSI TS 102 361-1 §5.1.2.1, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SUPERFRAME_US: u32 = 360_000;

/// Bits in the field between the two payload halves of any burst: frame sync or embedded signalling.
/// ETSI TS 102 361-1 §4.2.2 and §6.1, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const CENTRE_BITS: usize = 48;

/// Bits of vocoder payload in a voice burst (2 × 108, labelled VS(215) down to VS(0)).
/// ETSI TS 102 361-1 §6.1 (figure 6.2), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const VOCODER_BITS: usize = 216;

/// Bits of payload in a data or control burst (2 × 98), after the two 10-bit Slot Type halves.
/// ETSI TS 102 361-1 §6.2 (figure 6.5), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const PAYLOAD_BITS: usize = 196;

/// Bits of one Slot Type half: the 20-bit Slot Type is split around the burst centre.
/// ETSI TS 102 361-1 §6.2 (figure 6.5), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SLOT_TYPE_HALF_BITS: usize = 10;

/// Bits in the CACH between two outbound bursts.
/// ETSI TS 102 361-1 §6.3 (figure 6.6), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const CACH_BITS: usize = 24;

/// Bits in one outbound slot: the 24-bit CACH and the 264-bit burst that follows it.
/// ETSI TS 102 361-1 §4.2.2 (figure 4.5) and §6.3, `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const SLOT_BITS: usize = CACH_BITS + BURST_BITS;

/// Bytes one outbound slot needs: 288 bits, exact.
pub const SLOT_BYTES: usize = SLOT_BITS / 8;

/// Bits of the EMB field of a voice burst: carried as two 8-bit halves either side of the embedded signalling.
/// ETSI TS 102 361-1 §6.1 (figure 6.4) and §9.1.2 (table 9.3), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const EMB_BITS: usize = 16;

/// Bits of embedded signalling (link control or reverse channel) in a voice burst's centre.
/// ETSI TS 102 361-1 §6.1 (figure 6.4), `https://www.etsi.org/deliver/etsi_TS/102300_102399/10236101/02.05.01_60/ts_10236101v020501p.pdf`.
pub const EMBEDDED_BITS: usize = 32;

/// What went wrong reading a frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The bits ended before the field did, or there were more of them than the field's length.
    Length,
    /// A field holds a value the standard reserves, or an opcode or data type this crate does not know.
    Reserved,
    /// A checksum or CRC did not match, after any repair the code allows.
    Crc,
    /// The forward error correction could not repair the block.
    Fec,
    /// The frame is not what was asked for: wrong sync, colour code, data type or opcode.
    Mismatch,
}
